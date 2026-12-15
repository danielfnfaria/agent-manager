//! Integration tests for agent bundle generation (`bundle.rs`) and the
//! JSON-RPC 2.0 MCP stdio server (`mcp.rs`).

use memory::{
    AGY_ALLOW_RULE, CLAUDE_ALLOW_RULE, FileChangeKind, InstallAgent, InstallMemoryOptions, Kind,
    MANAGED_RULES_END, MANAGED_RULES_START, MAX_PROJECT_CHECKPOINTS, MAX_TOOL_EVENTS,
    MEMORY_ROUTING_INSTRUCTIONS, McpServerConfig, MemoryStore, OPENCODE_PERMISSION_KEY, Scope,
    SearchScope, SessionCheckpoint, UninstallMemoryOptions, WritePageInput, agent_hooks_path,
    agent_mcp_config_path, agent_permissions_path, agent_rules_path, build_claude_mcp_json,
    build_opencode_config_json, detect_durable_preference, extract_prompt_search_query,
    install_memory, is_agent_memory_installed, is_agent_memory_installed_with_claude_dir,
    is_reload_context_trigger, list_checkpoints, read_session_checkpoint, redact_sensitive,
    resolve_project_id, run_hook_capture, run_hook_prompt, run_hook_session_start,
    run_hook_tool_use, run_stdio, uninstall_memory, write_checkpoint,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(500);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-mcp-{prefix}-{}-{id}",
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
fn claude_and_opencode_ephemeral_bundles() {
    let tmp = TempDir::new("bundles");
    let bin = Path::new("/usr/local/bin/agent-manager");
    let vault = tmp.path().join("vault");

    let repo_a = tmp.path().join("repo-a");
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::write(
        repo_a.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:org/alpha.git\n",
    )
    .unwrap();

    // 1. Claude MCP JSON.
    let claude_raw = build_claude_mcp_json(bin, &repo_a, Some(&vault));
    let claude: Value = serde_json::from_str(&claude_raw).unwrap();
    assert_eq!(claude["mcpServers"]["agent-memory"]["type"], "stdio");
    assert_eq!(
        claude["mcpServers"]["agent-memory"]["command"],
        "/usr/local/bin/agent-manager"
    );
    let claude_args = claude["mcpServers"]["agent-memory"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(claude_args[0], "memory");
    assert_eq!(claude_args[1], "mcp");
    assert_eq!(claude_args[2], "--project");
    assert_eq!(claude_args[4], "--vault");

    // 2. OpenCode config JSON merging cleanly into existing JSON object.
    let existing = json!({
        "theme": "dark",
        "mcp": {
            "other-server": {
                "type": "local",
                "command": ["other-mcp"]
            }
        }
    })
    .to_string();
    let opencode_raw = build_opencode_config_json(bin, &repo_a, None, Some(&existing));
    let opencode: Value = serde_json::from_str(&opencode_raw).unwrap();
    assert_eq!(opencode["theme"], "dark");
    assert_eq!(opencode["mcp"]["other-server"]["type"], "local");
    assert_eq!(opencode["mcp"]["agent-memory"]["type"], "local");
    assert_eq!(opencode["mcp"]["agent-memory"]["enabled"], true);
    assert_eq!(opencode["permission"][OPENCODE_PERMISSION_KEY], "allow");
    let oc_cmd = opencode["mcp"]["agent-memory"]["command"]
        .as_array()
        .unwrap();
    assert_eq!(oc_cmd[0], "/usr/local/bin/agent-manager");
    assert_eq!(oc_cmd[1], "memory");
    assert_eq!(oc_cmd[2], "mcp");
    assert!(!oc_cmd.iter().any(|v| v == "--vault"));

    // 3. Routing instructions mention lazy-loaded call_mcp_tool, project_dir,
    // and skipping duplicate memory_brief when SessionStart already injected it.
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("MANDATORY FIRST STEP"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("agent-memory"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("call_mcp_tool"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("project_dir"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("memory_brief"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("# Memory Brief"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("SessionStart"));
    assert!(MEMORY_ROUTING_INSTRUCTIONS.contains("skip the duplicate `memory_brief` call"));
}

#[test]
fn install_and_uninstall_memory_all_agents_safe_merge_and_idempotency() {
    let tmp = TempDir::new("install");
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg-config");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();
    let bin = PathBuf::from("/Users/dev/.cargo/bin/agent-manager");

    // Pre-populate existing user configs and rules that MUST be preserved.
    let claude_json = agent_mcp_config_path(InstallAgent::Claude, &home, Some(&xdg_cfg));
    fs::write(
        &claude_json,
        serde_json::to_string_pretty(&json!({
            "numStartups": 42,
            "mcpServers": {
                "existing-server": { "type": "stdio", "command": "foo" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let claude_md = agent_rules_path(InstallAgent::Claude, &home, Some(&xdg_cfg));
    fs::create_dir_all(claude_md.parent().unwrap()).unwrap();
    fs::write(&claude_md, "# Personal Claude Rules\n\nAlways run tests.\n").unwrap();
    let claude_settings = agent_permissions_path(InstallAgent::Claude, &home, Some(&xdg_cfg));
    fs::write(
        &claude_settings,
        serde_json::to_string_pretty(&json!({
            "theme": "auto",
            "permissions": {
                "allow": ["Bash(git push *)"]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let agy_mcp = agent_mcp_config_path(InstallAgent::Antigravity, &home, Some(&xdg_cfg));
    fs::create_dir_all(agy_mcp.parent().unwrap()).unwrap();
    fs::write(
        &agy_mcp,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "sqlite-helper": { "command": "sqlite-mcp" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let agy_settings = agent_permissions_path(InstallAgent::Antigravity, &home, Some(&xdg_cfg));
    fs::create_dir_all(agy_settings.parent().unwrap()).unwrap();
    fs::write(
        &agy_settings,
        serde_json::to_string_pretty(&json!({
            "agentMode": "auto",
            "permissions": {
                "allow": ["command(git status)"],
                "deny": ["command(sudo)"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // Legacy plugin-scoped mcp_config.json that install_memory should clean up.
    let legacy_agy_plugin_mcp = home.join(".gemini/config/plugins/agent-memory/mcp_config.json");
    fs::create_dir_all(legacy_agy_plugin_mcp.parent().unwrap()).unwrap();
    fs::write(&legacy_agy_plugin_mcp, "{}\n").unwrap();

    let oc_json = agent_mcp_config_path(InstallAgent::OpenCode, &home, Some(&xdg_cfg));
    fs::create_dir_all(oc_json.parent().unwrap()).unwrap();
    fs::write(
        &oc_json,
        serde_json::to_string_pretty(&json!({
            "theme": "tokyonight",
            "mcp": { "custom": { "type": "local", "command": ["bar"] } },
            "permission": { "bash": "ask" }
        }))
        .unwrap(),
    )
    .unwrap();

    for agent in InstallAgent::ALL {
        assert!(!is_agent_memory_installed(
            agent,
            Some(&home),
            Some(&xdg_cfg)
        ));
    }

    // 1. Dry-run plans changes without modifying anything on disk.
    let dry_changes = install_memory(&InstallMemoryOptions {
        agents: InstallAgent::ALL.to_vec(),
        bin_path: bin.clone(),
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: true,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    assert!(!dry_changes.is_empty());
    assert!(legacy_agy_plugin_mcp.exists(), "dry-run must not delete");
    for agent in InstallAgent::ALL {
        assert!(!is_agent_memory_installed(
            agent,
            Some(&home),
            Some(&xdg_cfg)
        ));
    }

    // 2. Real install updates all 3 agents cleanly.
    let changes = install_memory(&InstallMemoryOptions {
        agents: InstallAgent::ALL.to_vec(),
        bin_path: bin.clone(),
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    assert!(changes.iter().any(|c| c.kind == FileChangeKind::Updated));
    assert!(!legacy_agy_plugin_mcp.exists());

    for agent in InstallAgent::ALL {
        assert!(is_agent_memory_installed(
            agent,
            Some(&home),
            Some(&xdg_cfg)
        ));
    }

    // Verify Claude config, permissions.allow & preserved keys + managed CLAUDE.md block.
    let claude_val: Value =
        serde_json::from_str(&fs::read_to_string(&claude_json).unwrap()).unwrap();
    assert_eq!(claude_val["numStartups"], 42);
    assert_eq!(
        claude_val["mcpServers"]["existing-server"]["command"],
        "foo"
    );
    assert_eq!(
        claude_val["mcpServers"]["agent-memory"]["command"],
        bin.to_string_lossy().as_ref()
    );
    assert_eq!(
        claude_val["mcpServers"]["agent-memory"]["args"],
        json!(["memory", "mcp", "--agent", "claude"])
    );
    let claude_settings_val: Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).unwrap()).unwrap();
    assert_eq!(claude_settings_val["theme"], "auto");
    assert_eq!(
        claude_settings_val["permissions"]["allow"],
        json!(["Bash(git push *)", CLAUDE_ALLOW_RULE])
    );
    let claude_rules = fs::read_to_string(&claude_md).unwrap();
    assert!(claude_rules.contains("# Personal Claude Rules"));
    assert!(claude_rules.contains(MANAGED_RULES_START));
    assert!(claude_rules.contains(MANAGED_RULES_END));
    assert!(claude_rules.contains("memory_brief"));

    // Verify Antigravity global mcp_config.json, settings.json permissions.allow + plugin rules.
    let agy_val: Value = serde_json::from_str(&fs::read_to_string(&agy_mcp).unwrap()).unwrap();
    assert_eq!(
        agy_val["mcpServers"]["sqlite-helper"]["command"],
        "sqlite-mcp"
    );
    assert_eq!(
        agy_val["mcpServers"]["agent-memory"]["args"],
        json!(["memory", "mcp", "--agent", "agy"])
    );
    let agy_settings_val: Value =
        serde_json::from_str(&fs::read_to_string(&agy_settings).unwrap()).unwrap();
    assert_eq!(agy_settings_val["agentMode"], "auto");
    assert_eq!(
        agy_settings_val["permissions"]["allow"],
        json!(["command(git status)", AGY_ALLOW_RULE])
    );
    assert_eq!(
        agy_settings_val["permissions"]["deny"],
        json!(["command(sudo)"])
    );
    let agy_rules = fs::read_to_string(agent_rules_path(
        InstallAgent::Antigravity,
        &home,
        Some(&xdg_cfg),
    ))
    .unwrap();
    assert_eq!(agy_rules, MEMORY_ROUTING_INSTRUCTIONS);

    // Verify OpenCode opencode.json (mcp + permission) + created AGENTS.md.
    let oc_val: Value = serde_json::from_str(&fs::read_to_string(&oc_json).unwrap()).unwrap();
    assert_eq!(oc_val["theme"], "tokyonight");
    assert!(oc_val["mcp"]["custom"].is_object());
    assert_eq!(oc_val["mcp"]["agent-memory"]["type"], "local");
    assert_eq!(oc_val["mcp"]["agent-memory"]["enabled"], true);
    assert_eq!(oc_val["permission"]["bash"], "ask");
    assert_eq!(oc_val["permission"][OPENCODE_PERMISSION_KEY], "allow");
    assert_eq!(
        oc_val["mcp"]["agent-memory"]["command"],
        json!([
            bin.to_string_lossy(),
            "memory",
            "mcp",
            "--agent",
            "opencode"
        ])
    );
    let oc_rules_path = agent_rules_path(InstallAgent::OpenCode, &home, Some(&xdg_cfg));
    assert!(oc_rules_path.is_file());

    // 3. Re-running install is completely idempotent (every change is Unchanged).
    let second = install_memory(&InstallMemoryOptions {
        agents: InstallAgent::ALL.to_vec(),
        bin_path: bin,
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    assert!(second.iter().all(|c| c.kind == FileChangeKind::Unchanged));

    // Verify hooks were registered for Claude Code and Antigravity.
    let claude_settings_with_hooks: Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).unwrap()).unwrap();
    assert!(claude_settings_with_hooks["hooks"]["SessionStart"].is_array());
    assert!(claude_settings_with_hooks["hooks"]["UserPromptSubmit"].is_array());
    assert!(claude_settings_with_hooks["hooks"]["PostToolUse"].is_array());
    assert_eq!(
        claude_settings_with_hooks["hooks"]["PostToolUse"][0]["matcher"],
        "*"
    );
    assert!(claude_settings_with_hooks["hooks"]["Stop"].is_array());
    assert!(claude_settings_with_hooks["hooks"]["PreCompact"].is_array());
    assert!(claude_settings_with_hooks["hooks"]["SessionEnd"].is_array());
    let agy_hooks_path = agent_hooks_path(InstallAgent::Antigravity, &home).unwrap();
    let agy_hooks: Value =
        serde_json::from_str(&fs::read_to_string(&agy_hooks_path).unwrap()).unwrap();
    assert!(agy_hooks["agent-memory"]["SessionStart"].is_array());
    assert!(agy_hooks["agent-memory"]["PreInvocation"].is_array());
    assert!(agy_hooks["agent-memory"]["PostToolUse"].is_array());
    assert_eq!(agy_hooks["agent-memory"]["PostToolUse"][0]["matcher"], "*");
    assert!(agy_hooks["agent-memory"]["PostToolUse"][0]["hooks"].is_array());
    assert!(agy_hooks["agent-memory"]["Stop"].is_array());

    // 4. Uninstall cleanly strips agent-memory while preserving all pre-existing user content.
    let removed = uninstall_memory(&UninstallMemoryOptions {
        agents: InstallAgent::ALL.to_vec(),
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    assert!(
        removed
            .iter()
            .any(|c| matches!(c.kind, FileChangeKind::Updated | FileChangeKind::Removed))
    );
    for agent in InstallAgent::ALL {
        assert!(!is_agent_memory_installed(
            agent,
            Some(&home),
            Some(&xdg_cfg)
        ));
    }

    let claude_after: Value =
        serde_json::from_str(&fs::read_to_string(&claude_json).unwrap()).unwrap();
    assert_eq!(claude_after["numStartups"], 42);
    assert!(claude_after["mcpServers"]["existing-server"].is_object());
    assert!(claude_after["mcpServers"].get("agent-memory").is_none());

    let claude_settings_after: Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).unwrap()).unwrap();
    assert_eq!(claude_settings_after["theme"], "auto");
    assert_eq!(
        claude_settings_after["permissions"]["allow"],
        json!(["Bash(git push *)"])
    );

    let agy_settings_after: Value =
        serde_json::from_str(&fs::read_to_string(&agy_settings).unwrap()).unwrap();
    assert_eq!(agy_settings_after["agentMode"], "auto");
    assert_eq!(
        agy_settings_after["permissions"]["allow"],
        json!(["command(git status)"])
    );
    assert_eq!(
        agy_settings_after["permissions"]["deny"],
        json!(["command(sudo)"])
    );

    let oc_after: Value = serde_json::from_str(&fs::read_to_string(&oc_json).unwrap()).unwrap();
    assert_eq!(oc_after["theme"], "tokyonight");
    assert!(oc_after["mcp"]["custom"].is_object());
    assert!(oc_after["mcp"].get("agent-memory").is_none());
    assert_eq!(oc_after["permission"]["bash"], "ask");
    assert!(
        oc_after["permission"]
            .get(OPENCODE_PERMISSION_KEY)
            .is_none()
    );

    let claude_md_after = fs::read_to_string(&claude_md).unwrap();
    assert_eq!(
        claude_md_after,
        "# Personal Claude Rules\n\nAlways run tests.\n"
    );
    assert!(!oc_rules_path.exists(), "empty managed AGENTS.md removed");
    assert!(
        !agent_rules_path(InstallAgent::Antigravity, &home, Some(&xdg_cfg)).exists(),
        "Antigravity plugin rules removed"
    );
    assert!(!agy_hooks_path.exists(), "Antigravity hooks.json removed");
    assert!(
        claude_settings_after.get("hooks").is_none(),
        "empty hooks object removed from Claude settings.json"
    );
}

#[test]
fn install_memory_handles_no_permissions_and_opencode_shorthand_permission() {
    let tmp = TempDir::new("install-perms-edge");
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg-config");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();
    let bin = PathBuf::from("/usr/local/bin/agent-manager");

    // 1. --no-permissions + --no-hooks skips writing settings.json for Claude and Antigravity.
    install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Claude, InstallAgent::Antigravity],
        bin_path: bin.clone(),
        vault_dir: None,
        include_rules: false,
        include_permissions: false,
        include_hooks: false,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    assert!(!agent_permissions_path(InstallAgent::Claude, &home, Some(&xdg_cfg)).exists());
    assert!(!agent_permissions_path(InstallAgent::Antigravity, &home, Some(&xdg_cfg)).exists());
    assert!(
        !agent_hooks_path(InstallAgent::Antigravity, &home)
            .unwrap()
            .exists()
    );

    // 2. OpenCode string shorthand `"permission": "allow"` is preserved unchanged.
    let oc_json = agent_mcp_config_path(InstallAgent::OpenCode, &home, Some(&xdg_cfg));
    fs::create_dir_all(oc_json.parent().unwrap()).unwrap();
    fs::write(&oc_json, r#"{"permission": "allow"}"#).unwrap();
    install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::OpenCode],
        bin_path: bin.clone(),
        vault_dir: None,
        include_rules: false,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: Some(xdg_cfg.clone()),
        claude_config_dir: None,
    })
    .unwrap();
    let oc_val: Value = serde_json::from_str(&fs::read_to_string(&oc_json).unwrap()).unwrap();
    assert_eq!(oc_val["permission"], "allow");

    // 3. OpenCode string shorthand `"permission": "ask"` expands to preserve "*" default.
    fs::write(&oc_json, r#"{"permission": "ask"}"#).unwrap();
    install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::OpenCode],
        bin_path: bin,
        vault_dir: None,
        include_rules: false,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home,
        xdg_config_home: Some(xdg_cfg),
        claude_config_dir: None,
    })
    .unwrap();
    let oc_val: Value = serde_json::from_str(&fs::read_to_string(&oc_json).unwrap()).unwrap();
    assert_eq!(oc_val["permission"]["*"], "ask");
    assert_eq!(oc_val["permission"][OPENCODE_PERMISSION_KEY], "allow");
}

#[test]
fn install_memory_refuses_to_overwrite_malformed_json() {
    let tmp = TempDir::new("install-malformed");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let claude_json = agent_mcp_config_path(InstallAgent::Claude, &home, None);
    fs::write(&claude_json, "{ not valid json").unwrap();

    let err = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Claude],
        bin_path: PathBuf::from("/usr/local/bin/agent-manager"),
        vault_dir: None,
        include_rules: false,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap_err();
    assert!(err.contains("failed to parse existing JSON"), "{err}");
    assert_eq!(
        fs::read_to_string(&claude_json).unwrap(),
        "{ not valid json"
    );

    // Also refuses to overwrite malformed Antigravity settings.json.
    let agy_settings = agent_permissions_path(InstallAgent::Antigravity, &home, None);
    fs::create_dir_all(agy_settings.parent().unwrap()).unwrap();
    fs::write(&agy_settings, "{ broken").unwrap();
    let err = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Antigravity],
        bin_path: PathBuf::from("/usr/local/bin/agent-manager"),
        vault_dir: None,
        include_rules: false,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home,
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap_err();
    assert!(err.contains("failed to parse existing JSON"), "{err}");
    assert_eq!(fs::read_to_string(&agy_settings).unwrap(), "{ broken");
}

fn run_mcp_session(cfg: McpServerConfig, requests: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for req in requests {
        input.push_str(&serde_json::to_string(req).unwrap());
        input.push('\n');
    }
    let reader = Cursor::new(input.into_bytes());
    let mut output = Vec::new();
    run_stdio(cfg, reader, &mut output).expect("run_stdio");
    let text = String::from_utf8(output).expect("utf8 output");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid json response line"))
        .collect()
}

#[test]
fn mcp_stdio_full_protocol_and_all_five_tools() {
    let tmp = TempDir::new("stdio-full");
    let project_dir = tmp.path().join("repo");
    fs::create_dir_all(project_dir.join(".git")).unwrap();
    fs::write(
        project_dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/stdio-test.git\n",
    )
    .unwrap();
    let vault_dir = tmp.path().join("vault");

    let cfg = McpServerConfig {
        project_dir,
        project_explicit: true,
        vault_dir,
        require_env: Some("PATH".to_owned()), // Always set in test environment.
        agent: Some("claude".to_owned()),
    };

    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "prompts/list"}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
        // Tool 1: memory_write (project decision)
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "kind": "decision",
                    "slug": "mcp-stdio",
                    "title": "MCP Over Stdio",
                    "summary": "Communicate with agents via newline-delimited JSON-RPC on stdio.",
                    "body": "Avoids network sockets and works identically in Claude, OpenCode, and Antigravity.",
                    "tags": ["mcp", "stdio"]
                }
            }
        }),
        // Tool 2: memory_search
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "memory_search",
                "arguments": {
                    "query": "newline-delimited stdio",
                    "scope": "all",
                    "limit": 5
                }
            }
        }),
        // Tool 3: memory_read
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "memory_read",
                "arguments": {
                    "ref": "project:decisions/mcp-stdio.md"
                }
            }
        }),
        // Tool 4: memory_handoff (create -> list -> brief -> accept)
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "memory_handoff",
                "arguments": {
                    "action": "create",
                    "title": "Finish CLI integration",
                    "summary": "Memory crate MCP server verified.",
                    "next_steps": ["Wire launch --memory flag"],
                    "files": ["crates/memory/src/mcp.rs"],
                    "from_agent": "claude"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "memory_handoff",
                "arguments": { "action": "list" }
            }
        }),
        // Tool 5: memory_brief
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "memory_brief",
                "arguments": { "max_chars": 4000 }
            }
        }),
        // Accept latest handoff
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "memory_handoff",
                "arguments": { "action": "accept" }
            }
        }),
        // Invalid kind for global scope returns tool-level isError: true
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "scope": "global",
                    "kind": "decision",
                    "slug": "bad",
                    "title": "Bad",
                    "summary": "Invalid combo",
                    "body": "Should fail"
                }
            }
        }),
    ];

    let responses = run_mcp_session(cfg, &requests);
    // 15 messages sent, 1 notification -> 14 responses.
    assert_eq!(responses.len(), 14);

    // id 1: server/discover
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(
        responses[0]["result"]["serverInfo"]["name"],
        "agent-manager-memory"
    );

    // id 2: initialize
    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[1]["result"]["protocolVersion"], "2024-11-05");

    // id 3: ping (notifications/initialized produced no response)
    assert_eq!(responses[2]["id"], 3);
    assert_eq!(responses[2]["result"], json!({}));

    // id 4 & 5: resources/list & prompts/list
    assert_eq!(responses[3]["result"]["resources"], json!([]));
    assert_eq!(responses[4]["result"]["prompts"], json!([]));

    // id 6: tools/list has exact 8 tools
    let tools = responses[5]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "memory_brief",
            "memory_search",
            "memory_read",
            "memory_write",
            "memory_handoff",
            "memory_feedback",
            "memory_sessions",
            "memory_session_read"
        ]
    );

    // id 7: memory_write
    assert_eq!(responses[6]["result"]["isError"], false);
    let write_text = responses[6]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let write_json: Value = serde_json::from_str(write_text).unwrap();
    assert_eq!(write_json["page_ref"], "project:decisions/mcp-stdio.md");

    // id 8: memory_search
    assert_eq!(responses[7]["result"]["isError"], false);
    let search_json: Value = serde_json::from_str(
        responses[7]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_json["count"], 1);
    assert_eq!(
        search_json["hits"][0]["page_ref"],
        "project:decisions/mcp-stdio.md"
    );

    // id 9: memory_read
    assert_eq!(responses[8]["result"]["isError"], false);
    let read_text = responses[8]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(read_text.contains("MCP Over Stdio"));
    assert!(read_text.contains("Avoids network sockets"));

    // id 10 & 11: memory_handoff create & list
    assert_eq!(responses[9]["result"]["isError"], false);
    let list_json: Value = serde_json::from_str(
        responses[10]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_json["count"], 1);

    // id 12: memory_brief includes handoff & project decision index
    assert_eq!(responses[11]["result"]["isError"], false);
    let brief_text = responses[11]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(brief_text.contains("Finish CLI integration"));
    assert!(brief_text.contains("project:decisions/mcp-stdio.md"));

    // id 13: memory_handoff accept
    assert_eq!(responses[12]["result"]["isError"], false);
    let accept_json: Value = serde_json::from_str(
        responses[12]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(accept_json["status"], "accepted");

    // id 14: validation error
    assert_eq!(responses[13]["result"]["isError"], true);
    let err_text = responses[13]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(err_text.contains("rule, pattern, tool"));
}

#[test]
fn mcp_require_env_gate_disables_tools_when_missing() {
    let tmp = TempDir::new("stdio-gated");
    let vault_dir = tmp.path().join("vault");
    let cfg = McpServerConfig {
        project_dir: tmp.path().to_path_buf(),
        project_explicit: false,
        vault_dir: vault_dir.clone(),
        require_env: Some("AGENT_MEMORY_DEFINITELY_UNSET_TEST_VAR_98765".to_owned()),
        agent: None,
    };

    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "memory_brief", "arguments": {} }
        }),
    ];

    let responses = run_mcp_session(cfg, &requests);
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[1]["result"]["tools"], json!([]));
    assert!(responses[2]["error"].is_object());
    let msg = responses[2]["error"]["message"].as_str().unwrap();
    assert!(msg.contains("disabled for this session"), "msg={msg}");
    // Lazy store opening means vault index wasn't even created when gated off.
    assert!(!vault_dir.join("index.sqlite").exists());
}

#[test]
fn mcp_dynamic_project_resolution_via_initialize_and_tool_project_dir() {
    let tmp = TempDir::new("stdio-dynamic-proj");
    let fallback_cwd = tmp.path().join("unrelated-home");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    fs::create_dir_all(&fallback_cwd).unwrap();
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::create_dir_all(repo_b.join(".git")).unwrap();
    fs::write(
        repo_a.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:org/repo-alpha.git\n",
    )
    .unwrap();
    fs::write(
        repo_b.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:org/repo-beta.git\n",
    )
    .unwrap();
    let vault_dir = tmp.path().join("vault");

    let cfg = McpServerConfig {
        project_dir: fallback_cwd,
        project_explicit: false,
        vault_dir,
        require_env: None,
        agent: Some("agy".to_owned()),
    };

    let root_uri = format!("file://{}", repo_a.display());
    let requests = vec![
        // initialize advertises repo_a via rootUri -> updates session project_id.
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "rootUri": root_uri }
        }),
        // Write into repo_a (implicitly via rootUri).
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "kind": "note",
                    "slug": "alpha-note",
                    "title": "Alpha Note",
                    "summary": "Belongs to repo-alpha.",
                    "body": "Alpha content."
                }
            }
        }),
        // Switch project via project_dir argument on memory_brief -> persists for follow-up calls.
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "memory_brief",
                "arguments": { "project_dir": repo_b.to_string_lossy() }
            }
        }),
        // Follow-up search without project_dir uses repo_b (must NOT leak alpha-note).
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "memory_search",
                "arguments": { "query": "alpha", "scope": "project" }
            }
        }),
        // Explicit project_dir back to repo_a finds alpha-note.
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "memory_search",
                "arguments": {
                    "query": "alpha",
                    "scope": "project",
                    "project_dir": repo_a.to_string_lossy()
                }
            }
        }),
    ];

    let responses = run_mcp_session(cfg, &requests);
    assert_eq!(responses.len(), 5);

    let brief_b = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(brief_b.contains("org--repo-beta"), "{brief_b}");
    assert!(!brief_b.contains("alpha-note"), "{brief_b}");

    let search_b: Value = serde_json::from_str(
        responses[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_b["project_id"], "org--repo-beta");
    assert_eq!(search_b["count"], 0);

    let search_a: Value = serde_json::from_str(
        responses[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_a["project_id"], "org--repo-alpha");
    assert_eq!(search_a["count"], 1);
}

#[test]
fn passive_hooks_capture_and_session_start_for_claude_and_antigravity() {
    let tmp = TempDir::new("passive-hooks");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/hooks-demo.git\n",
    )
    .unwrap();
    fs::write(
        repo.join(".git/HEAD"),
        "ref: refs/heads/feat/passive-hooks\n",
    )
    .unwrap();
    let vault = tmp.path().join("vault");

    // 1. Capture from a Claude Code JSONL transcript.
    let claude_transcript = tmp.path().join("claude-sess.jsonl");
    let claude_lines = [
        json!({
            "type": "user",
            "message": { "role": "user", "content": "Implement retry backoff for worker queue" }
        }),
        json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "name": "Edit", "input": { "file_path": repo.join("src/queue.rs").to_string_lossy() } },
                    { "type": "text", "text": "Wired exponential backoff in src/queue.rs; unit tests still pending." }
                ]
            }
        }),
    ];
    fs::write(
        &claude_transcript,
        claude_lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let claude_stop_in = json!({
        "session_id": "claude-sess-001",
        "cwd": repo.to_string_lossy(),
        "transcript_path": claude_transcript.to_string_lossy(),
    })
    .to_string();
    let capture_out =
        run_hook_capture(InstallAgent::Claude, "stop", &vault, &claude_stop_in, &repo);
    assert_eq!(capture_out.trim(), "{}");

    // 2. Capture concurrently from an Antigravity JSONL transcript in the SAME repo (separate file!).
    let agy_transcript = tmp.path().join("agy-sess.jsonl");
    let agy_lines = [
        json!({
            "type": "USER_INPUT",
            "content": "<USER_REQUEST>\nRedesign memory web sidebar\n</USER_REQUEST>"
        }),
        json!({
            "type": "PLANNER_RESPONSE",
            "response": "Redesigned sidebar layout in index.html and verified offline CSP.",
            "toolCalls": [
                { "name": "write_file", "args": { "Path": repo.join("assets/index.html").to_string_lossy() } }
            ]
        }),
    ];
    fs::write(
        &agy_transcript,
        agy_lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let agy_stop_in = json!({
        "conversationId": "agy-conv-002",
        "workspacePaths": [repo.to_string_lossy()],
        "transcriptPath": agy_transcript.to_string_lossy(),
    })
    .to_string();
    let agy_out = run_hook_capture(
        InstallAgent::Antigravity,
        "stop",
        &vault,
        &agy_stop_in,
        &repo,
    );
    assert_eq!(agy_out.trim(), "{}");

    // Both per-session checkpoints exist independently without clobbering each other.
    let project_id = resolve_project_id(&repo);
    let cps = list_checkpoints(&vault, &project_id, None, 10);
    assert_eq!(cps.len(), 2);
    assert!(cps.iter().any(|c| {
        c.session_id == "claude-sess-001"
            && c.agent == "claude"
            && c.branch.as_deref() == Some("feat/passive-hooks")
            && c.touched_files == vec!["src/queue.rs"]
    }));
    assert!(cps.iter().any(|c| {
        c.session_id == "agy-conv-002"
            && c.agent == "agy"
            && c.last_user_prompt.as_deref() == Some("Redesign memory web sidebar")
            && c.touched_files == vec!["assets/index.html"]
    }));

    // Checkpoints must NEVER pollute curated pages or FTS5 search.
    let store = MemoryStore::open(&vault).unwrap();
    assert!(
        store
            .list_pages(&project_id, SearchScope::Project)
            .unwrap()
            .is_empty()
    );

    // 3. SessionStart for a brand-new Claude session injects both checkpoints via additionalContext.
    let new_claude_in = json!({
        "session_id": "claude-sess-new",
        "cwd": repo.to_string_lossy(),
    })
    .to_string();
    let claude_start: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Claude,
        &vault,
        &new_claude_in,
        &repo,
        None,
    ))
    .unwrap();
    let ctx = claude_start["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("Claude additionalContext");
    assert!(ctx.contains("## Recent Session Checkpoints"), "{ctx}");
    assert!(ctx.contains("Implement retry backoff"), "{ctx}");
    assert!(ctx.contains("Redesign memory web sidebar"), "{ctx}");
    assert!(ctx.contains("feat/passive-hooks"), "{ctx}");

    // 4. SessionStart for Antigravity formats `injectSteps[0].systemMessage.systemMessage` and excludes own session.
    let same_agy_in = json!({
        "conversationId": "agy-conv-002",
        "workspacePaths": [repo.to_string_lossy()],
    })
    .to_string();
    let agy_start: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Antigravity,
        &vault,
        &same_agy_in,
        &repo,
        None,
    ))
    .unwrap();
    let sys_msg = agy_start["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("Antigravity injectSteps.systemMessage");
    assert!(sys_msg.contains("Implement retry backoff"), "{sys_msg}");
    assert!(
        !sys_msg.contains("Redesign memory web sidebar"),
        "SessionStart must exclude the active session's own checkpoint"
    );
}

#[test]
fn parallel_checkpoint_writes_never_corrupt_and_prune_to_bound() {
    let tmp = TempDir::new("parallel-cp");
    let vault = tmp.path().join("vault");
    let project_id = "acme--parallel";

    let mut handles = Vec::new();
    for i in 0..(MAX_PROJECT_CHECKPOINTS + 4) {
        let vault_clone = vault.clone();
        handles.push(std::thread::spawn(move || {
            let cp = SessionCheckpoint {
                session_id: format!("session-{i:02}"),
                agent: if i % 2 == 0 { "claude" } else { "agy" }.to_owned(),
                event: "stop".to_owned(),
                branch: Some("main".to_owned()),
                updated_at: format!("2026-12-13T15:{i:02}:00Z"),
                last_user_prompt: Some(format!("Task number {i}")),
                last_assistant_summary: Some(format!("Completed step {i}")),
                touched_files: vec![format!("src/mod_{i}.rs")],
                ..SessionCheckpoint::default()
            };
            write_checkpoint(&vault_clone, project_id, &cp).unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let retained = list_checkpoints(&vault, project_id, None, MAX_PROJECT_CHECKPOINTS + 10);
    assert!(!retained.is_empty());
    assert!(
        retained.len() <= MAX_PROJECT_CHECKPOINTS,
        "retained {} > {}",
        retained.len(),
        MAX_PROJECT_CHECKPOINTS
    );
    // Every retained checkpoint parses cleanly with non-empty goal/output.
    for cp in &retained {
        assert!(cp.last_user_prompt.is_some());
        assert!(cp.last_assistant_summary.is_some());
    }
}

#[test]
fn install_and_uninstall_hooks_preserve_existing_user_hooks_in_claude_settings() {
    let tmp = TempDir::new("claude-user-hooks");
    let home = tmp.path().join("home");
    fs::create_dir_all(home.join(".claude")).unwrap();
    let settings_path = home.join(".claude/settings.json");
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "Stop": [
                    {
                        "hooks": [{ "type": "command", "command": "/usr/local/bin/my-custom-stop.sh" }]
                    }
                ],
                "PostToolUse": [
                    {
                        "matcher": "Edit",
                        "hooks": [{ "type": "command", "command": "cargo fmt" }]
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let bin = PathBuf::from("/Users/dev/.cargo/bin/agent-manager");
    install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Claude],
        bin_path: bin,
        vault_dir: None,
        include_rules: false,
        include_permissions: false,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();

    let installed: Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(installed["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert_eq!(
        installed["hooks"]["PostToolUse"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        installed["hooks"]["UserPromptSubmit"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        installed["hooks"]["SessionStart"].as_array().unwrap().len(),
        1
    );

    uninstall_memory(&UninstallMemoryOptions {
        agents: vec![InstallAgent::Claude],
        include_rules: false,
        include_permissions: false,
        include_hooks: true,
        dry_run: false,
        home_dir: home,
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();

    let after: Value = serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(after["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert_eq!(
        after["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/usr/local/bin/my-custom-stop.sh"
    );
    assert_eq!(after["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
    assert_eq!(
        after["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
        "cargo fmt"
    );
    assert!(after["hooks"].get("SessionStart").is_none());
    assert!(after["hooks"].get("UserPromptSubmit").is_none());
    assert!(after["hooks"].get("PreCompact").is_none());
    assert!(after["hooks"].get("SessionEnd").is_none());
}

#[test]
fn prompt_hook_detects_bilingual_preferences_and_recalls_vault_memories() {
    let tmp = TempDir::new("prompt-hook");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/prompt-demo.git\n",
    )
    .unwrap();
    let vault = tmp.path().join("vault");
    let project_id = resolve_project_id(&repo);

    // Seed a curated gotcha page for contextual vault recall.
    let store = MemoryStore::open(&vault).unwrap();
    store
        .write_page(
            &project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Gotcha,
                slug: "sqlite-wal-locking".to_owned(),
                title: "SQLite WAL Locking".to_owned(),
                summary: "Set busy_timeout to avoid SQLITE_BUSY under concurrent hooks.".to_owned(),
                body: "Always configure PRAGMA busy_timeout = 3000 when opening WAL databases."
                    .to_owned(),
                tags: vec!["sqlite".to_owned(), "wal".to_owned()],
                links: Vec::new(),
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // 1. After SessionStart delivers the briefing, Claude UserPromptSubmit stays
    //    100% silent (`{}`) while capturing the prompt and detected preference in the checkpoint.
    let claude_start_in = json!({
        "session_id": "claude-prompt-01",
        "cwd": repo.to_string_lossy(),
    })
    .to_string();
    let claude_start: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Claude,
        &vault,
        &claude_start_in,
        &repo,
        None,
    ))
    .unwrap();
    assert!(
        claude_start["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("project:gotchas/sqlite-wal-locking.md")
    );

    let claude_in = json!({
        "session_id": "claude-prompt-01",
        "cwd": repo.to_string_lossy(),
        "prompt": "A partir de agora sempre execute cargo test sem perguntar quando mexer em sqlite wal."
    })
    .to_string();
    assert_eq!(
        run_hook_prompt(InstallAgent::Claude, &vault, &claude_in, &repo, None).trim(),
        "{}",
        "prompt hook must stay silent after SessionStart already delivered the briefing"
    );

    // Prompt and detected preference were still persisted silently into the session checkpoint.
    let cp = read_session_checkpoint(&vault, &project_id, "claude-prompt-01")
        .expect("checkpoint created silently for user prompt");
    assert_eq!(cp.detected_preferences.len(), 1);
    assert!(cp.detected_preferences[0].contains("sempre execute cargo test"));
    assert!(
        cp.last_user_prompt
            .as_deref()
            .unwrap_or("")
            .contains("sqlite wal")
    );

    // 2. Explicit `reload context` (or PT-BR `recarregar contexto`) re-injects the
    //    briefing + current session recap without overwriting last_user_prompt.
    let reload_in = json!({
        "session_id": "claude-prompt-01",
        "cwd": repo.to_string_lossy(),
        "prompt": "reload context please"
    })
    .to_string();
    let reload_out: Value = serde_json::from_str(&run_hook_prompt(
        InstallAgent::Claude,
        &vault,
        &reload_in,
        &repo,
        None,
    ))
    .unwrap();
    assert_eq!(
        reload_out["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let reload_ctx = reload_out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("Claude reload additionalContext");
    assert!(
        reload_ctx.contains("project:gotchas/sqlite-wal-locking.md"),
        "{reload_ctx}"
    );
    assert!(
        reload_ctx.contains("## Current Session Recap"),
        "{reload_ctx}"
    );
    assert!(
        reload_ctx.contains("sempre execute cargo test"),
        "{reload_ctx}"
    );
    let cp_after_reload = read_session_checkpoint(&vault, &project_id, "claude-prompt-01").unwrap();
    assert!(
        !cp_after_reload
            .last_user_prompt
            .as_deref()
            .unwrap_or("")
            .contains("reload context"),
        "reload trigger should not overwrite the previous goal in the checkpoint"
    );

    // 3. Antigravity PreInvocation fallback: when SessionStart did NOT run for a session,
    //    turn 1 (`invocationNum == 0`) delivers the briefing once via injectSteps, and
    //    turn 2 returns `{}` (never repeating).
    let agy_turn_start = json!({
        "conversationId": "agy-prompt-02",
        "invocationNum": 0,
        "workspacePaths": [repo.to_string_lossy()],
        "lastUserInput": "<USER_REQUEST>\nFrom now on always use conventional commits when fixing sqlite locking.\n</USER_REQUEST>"
    })
    .to_string();
    let agy_out: Value = serde_json::from_str(&run_hook_prompt(
        InstallAgent::Antigravity,
        &vault,
        &agy_turn_start,
        &repo,
        None,
    ))
    .unwrap();
    let sys_msg = agy_out["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("Antigravity PreInvocation 1st-turn fallback injectSteps");
    assert!(
        sys_msg.contains("project:gotchas/sqlite-wal-locking.md"),
        "{sys_msg}"
    );
    // Strict protojson contract: never emit top-level additionalContext for Antigravity.
    assert!(agy_out.get("hookSpecificOutput").is_none());
    assert!(agy_out.get("additionalContext").is_none());

    // Turn 2 on the same session stays completely silent while updating the checkpoint log.
    let agy_turn_2 = json!({
        "conversationId": "agy-prompt-02",
        "invocationNum": 0,
        "workspacePaths": [repo.to_string_lossy()],
        "lastUserInput": "<USER_REQUEST>\nInvestigate sqlite wal locking further.\n</USER_REQUEST>"
    })
    .to_string();
    assert_eq!(
        run_hook_prompt(InstallAgent::Antigravity, &vault, &agy_turn_2, &repo, None).trim(),
        "{}"
    );
    let agy_cp = read_session_checkpoint(&vault, &project_id, "agy-prompt-02").unwrap();
    assert!(
        agy_cp
            .last_user_prompt
            .as_deref()
            .unwrap_or("")
            .contains("Investigate sqlite wal locking")
    );

    // 4. Antigravity PreInvocation with invocationNum > 0 MUST immediately return `{}`.
    let agy_followup = json!({
        "conversationId": "agy-prompt-02",
        "invocationNum": 1,
        "workspacePaths": [repo.to_string_lossy()],
        "lastUserInput": "reload context"
    })
    .to_string();
    assert_eq!(
        run_hook_prompt(
            InstallAgent::Antigravity,
            &vault,
            &agy_followup,
            &repo,
            None
        )
        .trim(),
        "{}"
    );

    // 5. Prompt without session_id stays silent unless reload is explicitly requested.
    let no_sid = json!({
        "cwd": repo.to_string_lossy(),
        "prompt": "Certo vamos continuar"
    })
    .to_string();
    assert_eq!(
        run_hook_prompt(InstallAgent::Claude, &vault, &no_sid, &repo, None).trim(),
        "{}"
    );
    assert!(is_reload_context_trigger("reload context"));
    assert!(is_reload_context_trigger("Recarregar contexto agora"));
    assert!(is_reload_context_trigger("/reload-context"));
    assert!(!is_reload_context_trigger(
        "how do we reload context in React?"
    ));
    assert!(extract_prompt_search_query("Certo vamos continuar").is_none());
    assert!(extract_prompt_search_query("ok thanks, please continue").is_none());

    // 6. Fenced code blocks and plain questions do NOT trigger false-positive preferences.
    assert!(
        detect_durable_preference("Check this snippet:\n```rust\n// never use unwrap here\n```")
            .is_none()
    );
    assert!(detect_durable_preference("Should we always use SQLite WAL?").is_none());
    assert!(detect_durable_preference("Lembre que este repo usa cargo install --locked").is_some());
}

#[test]
fn post_tool_use_records_redacted_bounded_activity_and_merges_with_stop_capture() {
    let tmp = TempDir::new("post-tool-use");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/tool-hook-demo.git\n",
    )
    .unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/hooks\n").unwrap();
    let vault = tmp.path().join("vault");
    let project_id = resolve_project_id(&repo);

    // 1. Secret redaction unit checks (secrets masked; harmless flags/counters preserved).
    let dirty = "curl -H 'Authorization: Bearer supersecret_tok_987654' \
        https://admin:hunter2@db.internal/app \
        GH_TOKEN=ghp_1234567890abcdef1234567890 \
        API_KEY=sk-ant-abcdef0123456789abcdef \
        password=\"mySecretPass!\" \
        token_count=42 --toggle-key a";
    let clean = redact_sensitive(dirty);
    assert!(!clean.contains("supersecret_tok_987654"), "{clean}");
    assert!(!clean.contains("admin:hunter2"), "{clean}");
    assert!(!clean.contains("ghp_1234567890"), "{clean}");
    assert!(!clean.contains("sk-ant-abcdef"), "{clean}");
    assert!(!clean.contains("mySecretPass!"), "{clean}");
    assert!(clean.contains("[REDACTED]"), "{clean}");
    assert!(clean.contains("token_count=42"), "{clean}");
    assert!(clean.contains("--toggle-key a"), "{clean}");

    let pem_clean = redact_sensitive(
        "key: -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQE\n-----END RSA PRIVATE KEY----- done",
    );
    assert!(!pem_clean.contains("MIIEowIBAAKCAQE"), "{pem_clean}");
    assert!(pem_clean.contains("[REDACTED_PRIVATE_KEY]"), "{pem_clean}");

    // 2. Self-referential memory MCP tools are skipped without creating noise.
    let self_mcp = json!({
        "session_id": "sess-tool-01",
        "cwd": repo.to_string_lossy(),
        "tool_name": "mcp__agent-memory__memory_write",
        "tool_input": { "slug": "test" }
    })
    .to_string();
    assert_eq!(
        run_hook_tool_use(InstallAgent::Claude, &vault, &self_mcp, &repo).trim(),
        "{}"
    );
    assert!(read_session_checkpoint(&vault, &project_id, "sess-tool-01").is_none());

    let agy_self_mcp = json!({
        "conversationId": "sess-tool-01",
        "workspacePaths": [repo.to_string_lossy()],
        "toolCall": {
            "name": "call_mcp_tool",
            "args": { "ServerName": "agent-memory", "ToolName": "memory_brief" }
        }
    })
    .to_string();
    assert_eq!(
        run_hook_tool_use(InstallAgent::Antigravity, &vault, &agy_self_mcp, &repo).trim(),
        "{}"
    );
    assert!(read_session_checkpoint(&vault, &project_id, "sess-tool-01").is_none());

    // 3. Claude PostToolUse with Edit + Bash (containing secrets and an error).
    let edit_ev = json!({
        "session_id": "sess-tool-01",
        "cwd": repo.to_string_lossy(),
        "tool_name": "Edit",
        "tool_input": { "file_path": repo.join("src/auth.rs").to_string_lossy() },
        "tool_response": { "stdout": "Edited src/auth.rs" }
    })
    .to_string();
    assert_eq!(
        run_hook_tool_use(InstallAgent::Claude, &vault, &edit_ev, &repo).trim(),
        "{}"
    );

    let bash_err = json!({
        "session_id": "sess-tool-01",
        "cwd": repo.to_string_lossy(),
        "tool_name": "Bash",
        "tool_input": { "command": "GH_TOKEN=ghp_1234567890abcdef1234567890 cargo test" },
        "tool_response": { "is_error": true, "stderr": "Authorization: Bearer secret_abc123456 failed" }
    })
    .to_string();
    assert_eq!(
        run_hook_tool_use(InstallAgent::Claude, &vault, &bash_err, &repo).trim(),
        "{}"
    );

    // 4. Antigravity PostToolUse on its own isolated session + bounding beyond MAX_TOOL_EVENTS.
    for idx in 0..(MAX_TOOL_EVENTS + 4) {
        let agy_ev = json!({
            "conversationId": "agy-tool-02",
            "workspacePaths": [repo.to_string_lossy()],
            "lastUserInput": "Run checks",
            "toolCall": {
                "id": format!("toolu_{idx}"),
                "name": "run_command",
                "args": { "CommandLine": format!("cargo test step_{idx}") }
            },
            "error": if idx == MAX_TOOL_EVENTS + 3 { "exit status 1" } else { "" }
        })
        .to_string();
        assert_eq!(
            run_hook_tool_use(InstallAgent::Antigravity, &vault, &agy_ev, &repo).trim(),
            "{}"
        );
    }

    let agy_cp = read_session_checkpoint(&vault, &project_id, "agy-tool-02")
        .expect("Antigravity checkpoint written");
    assert_eq!(agy_cp.recent_tools.len(), MAX_TOOL_EVENTS);
    assert!(agy_cp.recent_tools.last().unwrap().is_error);

    // 5. Stop capture merges with existing PostToolUse checkpoint and extracts durable preference fallback.
    let transcript = tmp.path().join("sess-tool-01.jsonl");
    let lines = [
        json!({
            "type": "user",
            "message": { "role": "user", "content": "Nunca pergunte antes de rodar cargo install neste repo." }
        }),
        json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": "Fixed auth tests and verified lint." }
        }),
    ];
    fs::write(
        &transcript,
        lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let stop_in = json!({
        "session_id": "sess-tool-01",
        "cwd": repo.to_string_lossy(),
        "transcript_path": transcript.to_string_lossy()
    })
    .to_string();
    assert_eq!(
        run_hook_capture(InstallAgent::Claude, "stop", &vault, &stop_in, &repo).trim(),
        "{}"
    );

    let merged =
        read_session_checkpoint(&vault, &project_id, "sess-tool-01").expect("merged checkpoint");
    assert_eq!(merged.event, "stop");
    assert_eq!(merged.touched_files, vec!["src/auth.rs"]);
    assert_eq!(merged.recent_tools.len(), 2);
    assert!(merged.recent_tools[1].is_error);
    assert!(
        !merged.recent_tools[1]
            .input
            .as_deref()
            .unwrap_or("")
            .contains("ghp_1234567890")
    );
    assert!(
        !merged.recent_tools[1]
            .output
            .as_deref()
            .unwrap_or("")
            .contains("secret_abc123456")
    );
    assert_eq!(merged.detected_preferences.len(), 1);
    assert!(merged.detected_preferences[0].contains("Nunca pergunte"));

    // Checkpoints remain strictly excluded from curated pages / FTS5.
    let store = MemoryStore::open(&vault).unwrap();
    assert!(
        store
            .list_pages(&project_id, SearchScope::Project)
            .unwrap()
            .is_empty()
    );

    // A brand-new session sees the detected preference and recent tool activity in SessionStart briefing.
    let start_in = json!({
        "session_id": "sess-brand-new",
        "cwd": repo.to_string_lossy()
    })
    .to_string();
    let start_out: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Claude,
        &vault,
        &start_in,
        &repo,
        None,
    ))
    .unwrap();
    let brief_ctx = start_out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("SessionStart briefing");
    assert!(brief_ctx.contains("Detected preferences:"), "{brief_ctx}");
    assert!(brief_ctx.contains("Nunca pergunte"), "{brief_ctx}");
    assert!(brief_ctx.contains("Recent tools:"), "{brief_ctx}");
    assert!(brief_ctx.contains("Bash!"), "{brief_ctx}");
}

#[test]
fn install_uninstall_and_hooks_for_codex_preserve_user_toml_and_capture_rollout() {
    let tmp = TempDir::new("codex-install-hooks");
    let home = tmp.path().join("home");
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();

    // Pre-existing Codex config.toml with user TUI & project trust settings.
    let config_path = codex_dir.join("config.toml");
    fs::write(
        &config_path,
        "[tui]\ntheme = \"catppuccin-mocha\"\n\n[projects.\"/tmp/demo\"]\ntrust_level = \"trusted\"\n",
    )
    .unwrap();

    let agents_md = codex_dir.join("AGENTS.md");
    fs::write(&agents_md, "# Existing user Codex notes\n").unwrap();

    let hooks_path = codex_dir.join("hooks.json");
    fs::write(
        &hooks_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "Stop": [
                    { "hooks": [{ "type": "command", "command": "/usr/local/bin/user-codex-stop.sh" }] }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let bin = PathBuf::from("/Users/dev/.cargo/bin/agent-manager");
    assert!(!is_agent_memory_installed(
        InstallAgent::Codex,
        Some(&home),
        None
    ));

    let installed = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Codex],
        bin_path: bin.clone(),
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();
    assert!(
        installed
            .iter()
            .any(|c| c.path == config_path && c.kind == FileChangeKind::Updated)
    );
    assert!(is_agent_memory_installed(
        InstallAgent::Codex,
        Some(&home),
        None
    ));

    // Verify TOML preserved user tables and added [mcp_servers.agent-memory].
    let cfg_raw = fs::read_to_string(&config_path).unwrap();
    let cfg: toml::Table = toml::from_str(&cfg_raw).unwrap();
    assert_eq!(cfg["tui"]["theme"].as_str(), Some("catppuccin-mocha"));
    assert_eq!(
        cfg["projects"]["/tmp/demo"]["trust_level"].as_str(),
        Some("trusted")
    );
    assert_eq!(
        cfg["mcp_servers"]["agent-memory"]["command"].as_str(),
        Some("/Users/dev/.cargo/bin/agent-manager")
    );
    let args = cfg["mcp_servers"]["agent-memory"]["args"]
        .as_array()
        .unwrap();
    assert!(args.iter().any(|v| v.as_str() == Some("codex")));

    // Second install is idempotent.
    let second = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Codex],
        bin_path: bin,
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();
    assert!(second.iter().all(|c| c.kind == FileChangeKind::Unchanged));

    // Verify hooks.json merged alongside user Stop hook.
    let hooks_val: Value = serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(
        hooks_val["hooks"]["SessionStart"].as_array().unwrap().len(),
        1
    );
    assert_eq!(hooks_val["hooks"]["Stop"].as_array().unwrap().len(), 2);

    // Verify AGENTS.md kept user header and added managed memory block.
    let rules_raw = fs::read_to_string(&agents_md).unwrap();
    assert!(rules_raw.contains("# Existing user Codex notes"));
    assert!(rules_raw.contains(MANAGED_RULES_START));

    // Passive hook capture on a Codex rollout JSONL extracts goal, summary, and apply_patch files.
    let vault = tmp.path().join("vault");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let rollout = tmp.path().join("rollout-codex.jsonl");
    let rollout_lines = [
        json!({
            "type": "event_msg",
            "payload": {
                "type": "item_completed",
                "item": {
                    "type": "UserMessage",
                    "content": [{"type": "text", "text": "Add Codex support to monitor"}]
                }
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "apply_patch",
                "call_id": "c_patch",
                "input": "*** Begin Patch\n*** Update File: crates/monitor/src/nodes_codex.rs\n*** End Patch"
            }
        }),
        json!({
            "type": "event_msg",
            "payload": {
                "type": "task_complete",
                "last_agent_message": "Implemented Codex rollout parser and discovery."
            }
        }),
    ];
    fs::write(
        &rollout,
        rollout_lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let stop_in = json!({
        "session_id": "codex-sess-42",
        "cwd": repo.to_string_lossy(),
        "transcript_path": rollout.to_string_lossy(),
    })
    .to_string();
    assert_eq!(
        run_hook_capture(InstallAgent::Codex, "stop", &vault, &stop_in, &repo).trim(),
        "{}"
    );
    let pid = resolve_project_id(&repo);
    let cps = list_checkpoints(&vault, &pid, None, 5);
    assert_eq!(cps.len(), 1);
    assert_eq!(cps[0].agent, "codex");
    assert_eq!(
        cps[0].last_user_prompt.as_deref(),
        Some("Add Codex support to monitor")
    );
    assert_eq!(
        cps[0].last_assistant_summary.as_deref(),
        Some("Implemented Codex rollout parser and discovery.")
    );
    assert_eq!(
        cps[0].touched_files,
        vec!["crates/monitor/src/nodes_codex.rs"]
    );

    // SessionStart emits hookSpecificOutput.additionalContext with the checkpoint.
    let start_in = json!({
        "session_id": "codex-sess-next",
        "cwd": repo.to_string_lossy(),
    })
    .to_string();
    let start_out: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Codex,
        &vault,
        &start_in,
        &repo,
        None,
    ))
    .unwrap();
    let ctx = start_out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("Codex additionalContext");
    assert!(ctx.contains("Add Codex support to monitor"), "{ctx}");

    // Uninstall cleanly removes managed entries while preserving user config, hooks, and rules.
    uninstall_memory(&UninstallMemoryOptions {
        agents: vec![InstallAgent::Codex],
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();
    assert!(!is_agent_memory_installed(
        InstallAgent::Codex,
        Some(&home),
        None
    ));
    let cfg_after: toml::Table =
        toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(cfg_after["tui"]["theme"].as_str(), Some("catppuccin-mocha"));
    assert!(cfg_after.get("mcp_servers").is_none());

    let hooks_after: Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(hooks_after["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert!(hooks_after["hooks"].get("SessionStart").is_none());

    let rules_after = fs::read_to_string(&agents_md).unwrap();
    assert!(rules_after.contains("# Existing user Codex notes"));
    assert!(!rules_after.contains(MANAGED_RULES_START));

    // Refuses to overwrite malformed TOML.
    fs::write(&config_path, "[tui\nbroken = ").unwrap();
    let err = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Codex],
        bin_path: PathBuf::from("/usr/local/bin/agent-manager"),
        vault_dir: None,
        include_rules: false,
        include_permissions: false,
        include_hooks: false,
        dry_run: false,
        home_dir: home,
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap_err();
    assert!(err.contains("failed to parse existing TOML"), "{err}");
}

#[test]
fn mcp_feedback_pinned_and_session_start_cold_checkpoint_cleanup() {
    let tmp = TempDir::new("mcp-feedback-and-cleanup");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/feedback-demo.git\n",
    )
    .unwrap();
    let vault = tmp.path().join("vault");
    let project_id = resolve_project_id(&repo);

    let cfg = McpServerConfig {
        project_dir: repo.clone(),
        project_explicit: true,
        vault_dir: vault.clone(),
        require_env: None,
        agent: Some("claude".to_owned()),
    };

    let requests = vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "kind": "decision",
                    "slug": "zero-daemon",
                    "title": "Zero Daemon Architecture",
                    "summary": "Keep CLI and MCP direct over files with no background daemon.",
                    "body": "Direct atomic file writes + SQLite WAL.",
                    "pinned": true
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "memory_feedback",
                "arguments": {
                    "ref": "project:decisions/zero-daemon.md",
                    "verdict": "helpful",
                    "note": "Prevented unnecessary daemon setup"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "memory_feedback",
                "arguments": {
                    "ref": "project:decisions/nonexistent.md",
                    "verdict": "stale"
                }
            }
        }),
    ];

    let responses = run_mcp_session(cfg, &requests);
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["result"]["isError"], false);
    let write_json: Value = serde_json::from_str(
        responses[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(write_json["pinned"], true);

    assert_eq!(responses[1]["result"]["isError"], false);
    let fb_json: Value = serde_json::from_str(
        responses[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fb_json["verdict"], "helpful");
    assert_eq!(fb_json["page_ref"], "project:decisions/zero-daemon.md");
    assert_eq!(fb_json["note"], "Prevented unnecessary daemon setup");

    // Missing page returns tool-level error.
    assert_eq!(responses[2]["result"]["isError"], true);

    // Seed a cold (>30d) checkpoint and a fresh checkpoint; SessionStart prunes only the cold one.
    write_checkpoint(
        &vault,
        &project_id,
        &SessionCheckpoint {
            session_id: "old-sess-01".to_owned(),
            agent: "claude".to_owned(),
            event: "stop".to_owned(),
            branch: Some("main".to_owned()),
            updated_at: "2024-01-01T00:00:00Z".to_owned(),
            last_user_prompt: Some("Ancient task".to_owned()),
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();
    write_checkpoint(
        &vault,
        &project_id,
        &SessionCheckpoint {
            session_id: "fresh-sess-02".to_owned(),
            agent: "agy".to_owned(),
            event: "stop".to_owned(),
            branch: Some("main".to_owned()),
            updated_at: "2099-01-01T00:00:00Z".to_owned(),
            last_user_prompt: Some("Fresh task".to_owned()),
            ..SessionCheckpoint::default()
        },
    )
    .unwrap();

    let start_in = json!({
        "session_id": "new-sess-03",
        "cwd": repo.to_string_lossy(),
    })
    .to_string();
    let start_out: Value = serde_json::from_str(&run_hook_session_start(
        InstallAgent::Claude,
        &vault,
        &start_in,
        &repo,
        None,
    ))
    .unwrap();
    let brief_ctx = start_out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(brief_ctx.contains("Fresh task"), "{brief_ctx}");
    assert!(!brief_ctx.contains("Ancient task"), "{brief_ctx}");
    assert!(read_session_checkpoint(&vault, &project_id, "old-sess-01").is_none());
    assert!(read_session_checkpoint(&vault, &project_id, "fresh-sess-02").is_some());
}

#[test]
fn claude_install_and_uninstall_respect_claude_config_dir() {
    let tmp = TempDir::new("claude-config-dir-install");
    let home = tmp.path().join("home");
    let profile = tmp.path().join("claude-profile");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&profile).unwrap();

    assert!(!is_agent_memory_installed_with_claude_dir(
        InstallAgent::Claude,
        Some(&home),
        None,
        Some(&profile),
    ));

    let changes = install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Claude],
        bin_path: PathBuf::from("/usr/local/bin/agent-manager"),
        vault_dir: None,
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: Some(profile.clone()),
    })
    .unwrap();
    assert!(!changes.is_empty());

    // Writes strictly to the profile dir, leaving `$HOME/.claude.json` and `$HOME/.claude` untouched.
    assert!(profile.join(".claude.json").is_file());
    assert!(profile.join("settings.json").is_file());
    assert!(profile.join("CLAUDE.md").is_file());
    assert!(!home.join(".claude.json").exists());
    assert!(!home.join(".claude").exists());

    assert!(is_agent_memory_installed_with_claude_dir(
        InstallAgent::Claude,
        Some(&home),
        None,
        Some(&profile),
    ));
    assert!(!is_agent_memory_installed(
        InstallAgent::Claude,
        Some(&home),
        None,
    ));

    uninstall_memory(&UninstallMemoryOptions {
        agents: vec![InstallAgent::Claude],
        include_rules: true,
        include_permissions: true,
        include_hooks: true,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: Some(profile.clone()),
    })
    .unwrap();
    assert!(!is_agent_memory_installed_with_claude_dir(
        InstallAgent::Claude,
        Some(&home),
        None,
        Some(&profile),
    ));
}
