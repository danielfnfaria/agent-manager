//! Integration tests for agent bundle generation (`bundle.rs`) and the
//! JSON-RPC 2.0 MCP stdio server (`mcp.rs`).

use memory::{
    MEMORY_ROUTING_INSTRUCTIONS, McpServerConfig, build_claude_mcp_json,
    build_opencode_config_json, materialize_agy_bundle, run_stdio,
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
fn claude_opencode_and_isolated_agy_bundles() {
    let tmp = TempDir::new("bundles");
    let bin = Path::new("/usr/local/bin/agent-manager");
    let vault = tmp.path().join("vault");

    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::create_dir_all(repo_b.join(".git")).unwrap();
    fs::write(
        repo_a.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:org/alpha.git\n",
    )
    .unwrap();
    fs::write(
        repo_b.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:org/beta.git\n",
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
    let oc_cmd = opencode["mcp"]["agent-memory"]["command"]
        .as_array()
        .unwrap();
    assert_eq!(oc_cmd[0], "/usr/local/bin/agent-manager");
    assert_eq!(oc_cmd[1], "memory");
    assert_eq!(oc_cmd[2], "mcp");
    assert!(!oc_cmd.iter().any(|v| v == "--vault"));

    // 3. Antigravity isolated per-project bundles never collide and clean up legacy plugin mcp_config.json.
    let bundle_root = tmp.path().join("agy-bundle");
    let legacy_plugin_mcp = bundle_root
        .join("org--alpha")
        .join(".agents/plugins/agent-memory/mcp_config.json");
    fs::create_dir_all(legacy_plugin_mcp.parent().unwrap()).unwrap();
    fs::write(&legacy_plugin_mcp, "{}\n").unwrap();

    let root_a = materialize_agy_bundle(&bundle_root, bin, &repo_a, Some(&vault)).unwrap();
    let root_b = materialize_agy_bundle(&bundle_root, bin, &repo_b, Some(&vault)).unwrap();
    assert_ne!(root_a, root_b);
    assert!(root_a.ends_with("org--alpha"));
    assert!(root_b.ends_with("org--beta"));
    assert!(
        !legacy_plugin_mcp.exists(),
        "legacy plugin mcp_config.json must be removed to avoid duplicate server prefixing"
    );

    for (root, expected_repo) in [(&root_a, &repo_a), (&root_b, &repo_b)] {
        let plugin_dir = root.join(".agents/plugins/agent-memory");
        let plugin_json: Value =
            serde_json::from_str(&fs::read_to_string(plugin_dir.join("plugin.json")).unwrap())
                .unwrap();
        assert_eq!(plugin_json["name"], "agent-memory");
        assert!(!plugin_dir.join("mcp_config.json").exists());

        let mcp_json: Value = serde_json::from_str(
            &fs::read_to_string(root.join(".agents/mcp_config.json")).unwrap(),
        )
        .unwrap();
        let args = mcp_json["mcpServers"]["agent-memory"]["args"]
            .as_array()
            .unwrap();
        assert_eq!(args[3], expected_repo.to_string_lossy().as_ref());

        let rules = fs::read_to_string(plugin_dir.join("rules/AGENTS.md")).unwrap();
        assert_eq!(rules, MEMORY_ROUTING_INSTRUCTIONS);
        assert!(rules.contains("MANDATORY FIRST STEP"));
        assert!(rules.contains("agent-memory"));
        assert!(rules.contains("call_mcp_tool"));
        assert!(rules.contains("ServerName"));
        assert!(rules.contains("ToolName"));
        assert!(rules.contains("memory_brief"));
        assert!(rules.contains("memory_search"));
        assert!(rules.contains("memory_write"));
        assert!(rules.contains("memory_handoff"));
    }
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

    // id 6: tools/list has exact 5 tools
    let tools = responses[5]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "memory_brief",
            "memory_search",
            "memory_read",
            "memory_write",
            "memory_handoff"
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
