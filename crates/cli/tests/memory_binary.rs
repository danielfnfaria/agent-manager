//! End-to-end binary tests for `agent-manager memory ...`, `agent-manager mcp`,
//! and `agent-manager launch [--memory | --no-memory] [--vault DIR]`.

mod common;

use common::TempDir;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-manager"));
    cmd.env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME");
    cmd
}

fn setup_fake_bins(root: &Path) -> PathBuf {
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).expect("create fake bin dir");
    for name in ["tmux", "claude", "agy", "opencode"] {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod fake bin");
    }
    bin_dir
}

fn run_mcp_session(
    args: &[&str],
    requests: &[Value],
    env_vars: &[(&str, &str)],
    remove_env: &[&str],
) -> Vec<Value> {
    let mut cmd = binary();
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    for k in remove_env {
        cmd.env_remove(k);
    }
    let mut child = cmd.spawn().expect("spawn mcp subprocess");
    {
        let stdin = child.stdin.as_mut().expect("mcp stdin");
        for req in requests {
            writeln!(stdin, "{req}").expect("write json-rpc line");
        }
    }
    let output = child.wait_with_output().expect("wait for mcp subprocess");
    assert_eq!(
        output.status.code(),
        Some(0),
        "mcp failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|e| panic!("invalid json-rpc response line {line:?}: {e}"))
        })
        .collect()
}

#[test]
fn memory_cli_full_lifecycle() {
    let tmp = TempDir::new();
    let project = tmp.path().join("demo-repo");
    let vault = tmp.path().join("vault");
    let config_dir = tmp.path().join("config");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

    // 1. `memory path` resolves paths without failing on empty vault.
    let out = binary()
        .args([
            "memory",
            "path",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
        ])
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let path_text = String::from_utf8_lossy(&out.stdout);
    assert!(
        path_text.contains(&format!("vault: {}", vault.display())),
        "{path_text}"
    );
    assert!(path_text.contains("project_id: "), "{path_text}");
    assert!(path_text.contains("project_dir: "), "{path_text}");
    assert!(
        path_text.contains(&format!("global_dir: {}", vault.join("_global").display())),
        "{path_text}"
    );

    // 2. `memory write` (project decision with --body) and global pattern with --body-stdin.
    let out = binary()
        .args([
            "memory",
            "write",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--kind",
            "decision",
            "--slug",
            "mcp-stdio",
            "--title",
            "Stdio MCP Transport",
            "--summary",
            "Use newline-delimited JSON-RPC over stdio with zero network sockets.",
            "--body",
            "All tool calls stay local over stdin/stdout.",
            "--tag",
            "mcp",
            "--tag",
            "architecture",
        ])
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let decision_ref = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(decision_ref, "project:decisions/mcp-stdio.md");

    let mut write_stdin = binary()
        .args([
            "memory",
            "write",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--scope",
            "global",
            "--kind",
            "rule",
            "--slug",
            "zero-network",
            "--title",
            "Zero Network Rule",
            "--summary",
            "Never open network sockets in agent-manager.",
            "--body-stdin",
        ])
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write_stdin
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"Always keep memory and monitoring 100% offline.\n")
        .unwrap();
    let out = write_stdin.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let rule_ref = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(rule_ref, "global:_rules/zero-network.md");

    // 3. `memory list` shows both pages.
    let out = binary()
        .args([
            "memory",
            "list",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let list_text = String::from_utf8_lossy(&out.stdout);
    assert!(list_text.contains(&decision_ref), "{list_text}");
    assert!(list_text.contains(&rule_ref), "{list_text}");

    // 4. `memory search` finds matches and prints clean message when empty.
    let out = binary()
        .args([
            "memory",
            "search",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "stdio",
            "transport",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let search_text = String::from_utf8_lossy(&out.stdout);
    assert!(
        search_text.contains("[project] project:decisions/mcp-stdio.md"),
        "{search_text}"
    );
    assert!(search_text.contains("Stdio MCP Transport"), "{search_text}");
    assert!(search_text.contains("mcp"), "{search_text}");

    let out = binary()
        .args([
            "memory",
            "search",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "zzzz_unmatched_token_9999",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("No memory matches found."),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 5. `memory read` returns full rendered Markdown.
    let out = binary()
        .args([
            "memory",
            "read",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            &decision_ref,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let read_text = String::from_utf8_lossy(&out.stdout);
    assert!(
        read_text.contains("title: Stdio MCP Transport"),
        "{read_text}"
    );
    assert!(
        read_text.contains("All tool calls stay local over stdin/stdout."),
        "{read_text}"
    );

    // 6. `memory handoff create / list / accept` and `memory brief`.
    let out = binary()
        .args([
            "memory",
            "handoff",
            "create",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--title",
            "Wire CLI tests",
            "--summary",
            "Memory crate implemented; finish CLI integration tests.",
            "--next",
            "Run cargo test",
            "--file",
            "crates/cli/src/memory_cli.rs",
            "--from-agent",
            "claude",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let create_text = String::from_utf8_lossy(&out.stdout);
    assert!(create_text.contains("created handoff"), "{create_text}");

    let out = binary()
        .args([
            "memory",
            "handoff",
            "list",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let handoff_list = String::from_utf8_lossy(&out.stdout);
    assert!(handoff_list.contains("pending"), "{handoff_list}");
    assert!(handoff_list.contains("Wire CLI tests"), "{handoff_list}");

    let out = binary()
        .args([
            "memory",
            "brief",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--max-chars",
            "4000",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let brief_text = String::from_utf8_lossy(&out.stdout);
    assert!(brief_text.contains("# Memory Brief"), "{brief_text}");
    assert!(brief_text.contains("Wire CLI tests"), "{brief_text}");
    assert!(brief_text.contains("Zero Network Rule"), "{brief_text}");
    assert!(brief_text.contains("Stdio MCP Transport"), "{brief_text}");

    let out = binary()
        .args([
            "memory",
            "handoff",
            "accept",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("accepted handoff"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 7. `memory reindex` succeeds and prints stats.
    let out = binary()
        .args([
            "memory",
            "reindex",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let reindex_text = String::from_utf8_lossy(&out.stdout);
    assert!(
        reindex_text.contains("reindexed: indexed="),
        "{reindex_text}"
    );

    // 8. `memory delete` removes an existing page and exits 1 when missing.
    let out = binary()
        .args([
            "memory",
            "delete",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            &decision_ref,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&format!("deleted {decision_ref}")),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let out = binary()
        .args([
            "memory",
            "delete",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            &decision_ref,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("memory page not found"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn mcp_stdio_server_top_level_memory_alias_and_require_env() {
    let tmp = TempDir::new();
    let project = tmp.path().join("mcp-repo");
    let vault = tmp.path().join("mcp-vault");
    fs::create_dir_all(&project).unwrap();

    let project_str = project.to_string_lossy().into_owned();
    let vault_str = vault.to_string_lossy().into_owned();

    // 1. Top-level `agent-manager mcp` handles full JSON-RPC handshake and all 5 tools.
    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "kind": "gotcha",
                    "slug": "tmux-exec",
                    "title": "Tmux Exec Quoting",
                    "summary": "Always pass /usr/bin/env before the binary in tmux commands.",
                    "body": "Prefixing with /usr/bin/env prevents tmux from invoking /bin/sh -c.",
                    "tags": ["tmux"]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "memory_search",
                "arguments": { "query": "tmux quoting" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "memory_read",
                "arguments": { "ref": "project:gotchas/tmux-exec.md" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "memory_handoff",
                "arguments": {
                    "action": "create",
                    "title": "Review MCP output",
                    "summary": "Verify all 5 tools respond cleanly."
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "memory_brief",
                "arguments": { "max_chars": 3000 }
            }
        }),
    ];

    let responses = run_mcp_session(
        &["mcp", "--vault", &vault_str, "--project", &project_str],
        &requests,
        &[],
        &[],
    );
    // Notification produces no response -> 8 responses for IDs 1..=8.
    assert_eq!(responses.len(), 8, "responses={responses:?}");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(
        responses[0]["result"]["serverInfo"]["name"],
        "agent-manager-memory"
    );
    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[2]["id"], 3);
    let tools = responses[2]["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 6, "expected 6 memory tools");

    let write_text = responses[3]["result"]["content"][0]["text"]
        .as_str()
        .expect("write text");
    assert!(
        write_text.contains("project:gotchas/tmux-exec.md"),
        "{write_text}"
    );

    let search_text = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .expect("search text");
    assert!(search_text.contains("Tmux Exec Quoting"), "{search_text}");

    let read_text = responses[5]["result"]["content"][0]["text"]
        .as_str()
        .expect("read text");
    assert!(
        read_text.contains("Prefixing with /usr/bin/env"),
        "{read_text}"
    );

    let handoff_text = responses[6]["result"]["content"][0]["text"]
        .as_str()
        .expect("handoff text");
    assert!(handoff_text.contains("Review MCP output"), "{handoff_text}");

    let brief_text = responses[7]["result"]["content"][0]["text"]
        .as_str()
        .expect("brief text");
    assert!(brief_text.contains("Review MCP output"), "{brief_text}");
    assert!(brief_text.contains("Tmux Exec Quoting"), "{brief_text}");

    // 2. `agent-manager memory mcp` alias works identically against the same vault.
    let alias_responses = run_mcp_session(
        &[
            "memory",
            "mcp",
            "--vault",
            &vault_str,
            "--project",
            &project_str,
        ],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "memory_read",
                    "arguments": { "ref": "project:gotchas/tmux-exec.md" }
                }
            }),
        ],
        &[],
        &[],
    );
    assert_eq!(alias_responses.len(), 3);
    assert_eq!(
        alias_responses[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert!(
        alias_responses[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Tmux Exec Quoting")
    );

    // 3. `--require-env` hides all tools when the env var is unset, and exposes them when set.
    let gated_off = run_mcp_session(
        &[
            "mcp",
            "--vault",
            &vault_str,
            "--project",
            &project_str,
            "--require-env",
            "AGENT_MEMORY_GATE_TEST",
        ],
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})],
        &[],
        &["AGENT_MEMORY_GATE_TEST"],
    );
    assert_eq!(gated_off.len(), 1);
    assert_eq!(
        gated_off[0]["result"]["tools"].as_array().unwrap().len(),
        0,
        "expected empty tools list when --require-env var is unset"
    );

    let gated_on = run_mcp_session(
        &[
            "mcp",
            "--vault",
            &vault_str,
            "--project",
            &project_str,
            "--require-env",
            "AGENT_MEMORY_GATE_TEST",
        ],
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})],
        &[("AGENT_MEMORY_GATE_TEST", "1")],
        &[],
    );
    assert_eq!(gated_on.len(), 1);
    assert_eq!(
        gated_on[0]["result"]["tools"].as_array().unwrap().len(),
        6,
        "expected 6 tools when --require-env var is set"
    );
}

#[test]
fn launch_dry_run_memory_injection_for_all_agents_and_config_defaults() {
    let tmp = TempDir::new();
    let bin_dir = setup_fake_bins(tmp.path());
    let proj_dir = tmp.path().join("repo");
    let config_dir = tmp.path().join("config");
    let xdg_data = tmp.path().join("data");
    let custom_vault = tmp.path().join("my-vault");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&xdg_data).unwrap();

    // --- Claude: without --memory -> no injection; with --memory -> --mcp-config + --append-system-prompt ---
    let claude_plain = binary()
        .args(["launch", "--dry-run", "claude", "--", "--model", "opus"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(claude_plain.status.code(), Some(0));
    let plain_out = String::from_utf8_lossy(&claude_plain.stdout);
    assert!(plain_out.contains("memory: disabled"), "{plain_out}");
    assert!(!plain_out.contains("--mcp-config"), "{plain_out}");
    assert!(!plain_out.contains("--append-system-prompt"), "{plain_out}");

    let claude_mem = binary()
        .args([
            "launch",
            "--dry-run",
            "--memory",
            "--vault",
            &custom_vault.to_string_lossy(),
            "claude",
            "--",
            "--model",
            "opus",
        ])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(claude_mem.status.code(), Some(0));
    let mem_out = String::from_utf8_lossy(&claude_mem.stdout);
    assert!(mem_out.contains("memory: enabled"), "{mem_out}");
    assert!(mem_out.contains("--mcp-config"), "{mem_out}");
    assert!(mem_out.contains("--append-system-prompt"), "{mem_out}");
    assert!(mem_out.contains("--session-id"), "{mem_out}");
    assert!(mem_out.contains("--model opus"), "{mem_out}");
    assert!(
        mem_out.contains(&custom_vault.to_string_lossy().into_owned()),
        "{mem_out}"
    );

    // --- OpenCode: OPENCODE_CONFIG_CONTENT only with --memory, never in footer split ---
    let oc_plain = binary()
        .args(["launch", "--dry-run", "opencode"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .env_remove("OPENCODE_CONFIG_CONTENT")
        .output()
        .unwrap();
    assert_eq!(oc_plain.status.code(), Some(0));
    let oc_plain_out = String::from_utf8_lossy(&oc_plain.stdout);
    assert!(oc_plain_out.contains("memory: disabled"), "{oc_plain_out}");
    assert!(
        !oc_plain_out.contains("OPENCODE_CONFIG_CONTENT"),
        "{oc_plain_out}"
    );

    let oc_mem = binary()
        .args(["launch", "--dry-run", "--memory", "opencode"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .env_remove("OPENCODE_CONFIG_CONTENT")
        .output()
        .unwrap();
    assert_eq!(oc_mem.status.code(), Some(0));
    let oc_mem_out = String::from_utf8_lossy(&oc_mem.stdout);
    assert!(oc_mem_out.contains("memory: enabled"), "{oc_mem_out}");
    assert!(
        oc_mem_out.contains("OPENCODE_CONFIG_CONTENT"),
        "{oc_mem_out}"
    );
    let create_line = oc_mem_out
        .lines()
        .find(|l| l.starts_with("tmux create:"))
        .expect("tmux create line");
    let footer_line = oc_mem_out
        .lines()
        .find(|l| l.starts_with("tmux footer:"))
        .expect("tmux footer line");
    assert!(
        create_line.contains("OPENCODE_CONFIG_CONTENT="),
        "{create_line}"
    );
    assert!(
        !footer_line.contains("OPENCODE_CONFIG_CONTENT"),
        "footer must not receive agent env: {footer_line}"
    );

    // --- Antigravity: without global install, `--memory` warns cleanly and never writes agy-bundle ---
    let agy_plain = binary()
        .args(["launch", "--dry-run", "agy"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(agy_plain.status.code(), Some(0));
    let agy_plain_out = String::from_utf8_lossy(&agy_plain.stdout);
    assert!(
        agy_plain_out.contains("memory: disabled"),
        "{agy_plain_out}"
    );
    assert!(!agy_plain_out.contains("--add-dir"), "{agy_plain_out}");

    let agy_bundle_base = xdg_data.join("agent-manager").join("agy-bundle");
    assert!(!agy_bundle_base.exists());

    let agy_mem = binary()
        .args(["launch", "--dry-run", "--memory", "agy"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(agy_mem.status.code(), Some(0));
    let agy_mem_out = String::from_utf8_lossy(&agy_mem.stdout);
    assert!(
        agy_mem_out.contains("agent-manager install memory --agent agy"),
        "{agy_mem_out}"
    );
    assert!(!agy_mem_out.contains("--add-dir"), "{agy_mem_out}");
    assert!(
        !agy_bundle_base.exists(),
        "launch --dry-run --memory agy must NOT materialize agy-bundle on disk"
    );

    // --- config.toml `[memory] enabled_by_default = true` enables memory by default; `--no-memory` overrides ---
    let cfg_app_dir = config_dir.join("agent-manager");
    fs::create_dir_all(&cfg_app_dir).unwrap();
    fs::write(
        cfg_app_dir.join("config.toml"),
        format!(
            "[memory]\nenabled_by_default = true\nvault_dir = \"{}\"\n",
            custom_vault.display()
        ),
    )
    .unwrap();

    let cfg_enabled = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(cfg_enabled.status.code(), Some(0));
    let cfg_enabled_out = String::from_utf8_lossy(&cfg_enabled.stdout);
    assert!(
        cfg_enabled_out.contains("memory: enabled"),
        "{cfg_enabled_out}"
    );
    assert!(
        cfg_enabled_out.contains("--mcp-config"),
        "{cfg_enabled_out}"
    );
    assert!(
        cfg_enabled_out.contains(&custom_vault.to_string_lossy().into_owned()),
        "{cfg_enabled_out}"
    );

    let cfg_overridden = binary()
        .args(["launch", "--dry-run", "--no-memory", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &xdg_data)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(cfg_overridden.status.code(), Some(0));
    let cfg_overridden_out = String::from_utf8_lossy(&cfg_overridden.stdout);
    assert!(
        cfg_overridden_out.contains("memory: disabled"),
        "{cfg_overridden_out}"
    );
    assert!(
        !cfg_overridden_out.contains("--mcp-config"),
        "{cfg_overridden_out}"
    );
}

#[test]
fn memory_web_help_and_arg_validation() {
    let help = binary().args(["memory", "--help"]).output().unwrap();
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("web [--project DIR]"), "{help_text}");

    let web_help = binary().args(["memory", "web", "--help"]).output().unwrap();
    assert_eq!(web_help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&web_help.stdout).contains("127.0.0.1"));

    let mcp_help = binary().args(["mcp", "--help"]).output().unwrap();
    assert_eq!(mcp_help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&mcp_help.stdout).contains("--agent NAME"));

    let bad_port = binary()
        .args(["memory", "web", "--port", "not-a-port"])
        .output()
        .unwrap();
    assert_eq!(bad_port.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_port.stderr).contains("invalid --port"));
}

#[test]
fn memory_cli_and_mcp_record_usage_telemetry() {
    let tmp = TempDir::new();
    let project = tmp.path().join("telemetry-repo");
    let vault = tmp.path().join("vault");
    let config_dir = tmp.path().join("config");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

    // Run CLI write + search + read + brief.
    let w = binary()
        .args([
            "memory",
            "write",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--kind",
            "note",
            "--slug",
            "telemetry-check",
            "--title",
            "Telemetry Check",
            "--summary",
            "Verify CLI telemetry recording.",
            "--body",
            "Recorded in usage.sqlite.",
        ])
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .output()
        .unwrap();
    assert_eq!(w.status.code(), Some(0));

    let s = binary()
        .args([
            "memory",
            "search",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "telemetry",
        ])
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &config_dir)
        .output()
        .unwrap();
    assert_eq!(s.status.code(), Some(0));

    // Run MCP with explicit `--agent agy`.
    let responses = run_mcp_session(
        &[
            "mcp",
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--agent",
            "agy",
        ],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "memory_brief", "arguments": {} }
            }),
        ],
        &[
            ("HOME", &tmp.path().to_string_lossy()),
            ("XDG_CONFIG_HOME", &config_dir.to_string_lossy()),
        ],
        &[],
    );
    assert_eq!(responses.len(), 2);

    // Inspect recorded telemetry via MemoryStore.
    let store = memory::MemoryStore::open(&vault).unwrap();
    let project_id = memory::resolve_project_id(&project);
    let snap = store.analytics_snapshot(Some(&project_id), 30).unwrap();
    assert_eq!(snap.effective_usage.cli_ops, 2);
    assert_eq!(snap.effective_usage.mcp_ops, 1);
    assert!(
        snap.effective_usage
            .by_agent
            .iter()
            .any(|a| a.agent == "agy" && a.briefs == 1)
    );
    assert!(
        snap.effective_usage
            .by_agent
            .iter()
            .any(|a| a.agent == "cli" && a.writes == 1 && a.searches == 1)
    );
}

#[test]
fn install_and_uninstall_memory_binary_end_to_end_and_launch_dedup() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg-config");
    let proj_dir = tmp.path().join("proj");
    let bin_dir = setup_fake_bins(tmp.path());
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();

    // 1. Dry-run writes nothing.
    let dry = binary()
        .args(["install", "memory", "--dry-run"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg_cfg)
        .output()
        .unwrap();
    assert_eq!(dry.status.code(), Some(0));
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("dry-run"), "{dry_out}");
    assert!(!home.join(".claude.json").exists());
    assert!(!home.join(".claude/settings.json").exists());
    assert!(!home.join(".gemini/config/mcp_config.json").exists());
    assert!(!home.join(".gemini/antigravity-cli/settings.json").exists());
    assert!(!xdg_cfg.join("opencode/opencode.json").exists());

    // 2. Real install registers all 3 agents cleanly.
    let install = binary()
        .args([
            "install",
            "memory",
            "--bin",
            "/Users/dev/.cargo/bin/agent-manager",
        ])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg_cfg)
        .output()
        .unwrap();
    assert_eq!(
        install.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&install.stderr)
    );
    assert!(home.join(".claude.json").is_file());
    assert!(home.join(".claude/settings.json").is_file());
    assert!(home.join(".claude/CLAUDE.md").is_file());
    assert!(home.join(".gemini/config/mcp_config.json").is_file());
    assert!(home.join(".gemini/antigravity-cli/settings.json").is_file());
    assert!(
        home.join(".gemini/config/plugins/agent-memory/rules/AGENTS.md")
            .is_file()
    );
    assert!(xdg_cfg.join("opencode/opencode.json").is_file());
    assert!(xdg_cfg.join("opencode/AGENTS.md").is_file());

    let claude_settings: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        claude_settings["permissions"]["allow"],
        json!(["mcp__agent-memory__*"])
    );
    let agy_settings: Value = serde_json::from_str(
        &fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        agy_settings["permissions"]["allow"],
        json!(["mcp(agent-memory/*)"])
    );
    let oc_json: Value =
        serde_json::from_str(&fs::read_to_string(xdg_cfg.join("opencode/opencode.json")).unwrap())
            .unwrap();
    assert_eq!(oc_json["permission"]["agent-memory_*"], "allow");

    // 3. After install, `launch --dry-run` detects global install and skips duplicate MCP injection.
    for agent in ["claude", "agy", "opencode"] {
        let out = binary()
            .args(["launch", "--dry-run", "--memory", agent])
            .current_dir(&proj_dir)
            .env("PATH", &bin_dir)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg_cfg)
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("memory: enabled (installed globally"),
            "agent={agent}\n{text}"
        );
        assert!(!text.contains("--mcp-config"), "agent={agent}\n{text}");
        assert!(
            !text.contains("OPENCODE_CONFIG_CONTENT"),
            "agent={agent}\n{text}"
        );
        assert!(!text.contains("--add-dir"), "agent={agent}\n{text}");
    }

    // 4. Uninstall cleanly removes the entries and managed files.
    let uninstall = binary()
        .args(["uninstall", "memory"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg_cfg)
        .output()
        .unwrap();
    assert_eq!(
        uninstall.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&uninstall.stderr)
    );
    let claude_json: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
    assert!(claude_json["mcpServers"].get("agent-memory").is_none());
    let claude_settings_after: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
            .unwrap();
    assert_eq!(claude_settings_after["permissions"]["allow"], json!([]));
    let agy_json: Value = serde_json::from_str(
        &fs::read_to_string(home.join(".gemini/config/mcp_config.json")).unwrap(),
    )
    .unwrap();
    assert!(agy_json["mcpServers"].get("agent-memory").is_none());
    let agy_settings_after: Value = serde_json::from_str(
        &fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(agy_settings_after["permissions"]["allow"], json!([]));
    let oc_after: Value =
        serde_json::from_str(&fs::read_to_string(xdg_cfg.join("opencode/opencode.json")).unwrap())
            .unwrap();
    assert!(oc_after["mcp"].get("agent-memory").is_none());
    assert!(oc_after.get("permission").is_none());
    assert!(
        !home
            .join(".gemini/config/plugins/agent-memory/rules/AGENTS.md")
            .exists()
    );
    assert!(
        !home
            .join(".gemini/config/plugins/agent-memory/hooks.json")
            .exists()
    );
    assert!(claude_settings_after.get("hooks").is_none());
}

#[test]
fn memory_hook_binary_roundtrip_capture_and_session_start() {
    let tmp = TempDir::new();
    let repo = tmp.path().join("repo");
    let vault = tmp.path().join("vault");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/bin-hooks.git\n",
    )
    .unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

    // 1. Capture a checkpoint via stdin JSON.
    let mut cap_child = binary()
        .args([
            "memory",
            "hook",
            "capture",
            "--agent",
            "agy",
            "--event",
            "stop",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = cap_child.stdin.take().unwrap();
        let payload = json!({
            "conversationId": "conv-prev",
            "workspacePaths": [repo.to_string_lossy()],
            "lastUserInput": "Add passive hook checkpointing",
            "lastAssistantMessage": "Wired capture and session-start hooks."
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let cap_out = cap_child.wait_with_output().unwrap();
    assert_eq!(cap_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&cap_out.stdout).trim(), "{}");

    // 2. New Claude session runs session-start hook and receives the prior agy checkpoint.
    let mut start_child = binary()
        .args([
            "memory",
            "hook",
            "session-start",
            "--agent",
            "claude",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = start_child.stdin.take().unwrap();
        let payload = json!({
            "session_id": "claude-next",
            "cwd": repo.to_string_lossy()
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let start_out = start_child.wait_with_output().unwrap();
    assert_eq!(start_out.status.code(), Some(0));
    let parsed: Value = serde_json::from_str(&String::from_utf8_lossy(&start_out.stdout)).unwrap();
    let ctx = parsed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("additionalContext present");
    assert!(ctx.contains("Recent Session Checkpoints"), "{ctx}");
    assert!(ctx.contains("Add passive hook checkpointing"), "{ctx}");
    assert!(
        ctx.contains("Wired capture and session-start hooks"),
        "{ctx}"
    );

    // 3. `memory hook tool-use` records redacted PostToolUse activity via stdin JSON.
    let mut tool_child = binary()
        .args([
            "memory",
            "hook",
            "tool-use",
            "--agent",
            "claude",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = tool_child.stdin.take().unwrap();
        let payload = json!({
            "session_id": "claude-next",
            "cwd": repo.to_string_lossy(),
            "tool_name": "Bash",
            "tool_input": { "command": "GH_TOKEN=ghp_1234567890abcdef1234567890 cargo test" },
            "tool_response": { "stdout": "ok" }
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let tool_out = tool_child.wait_with_output().unwrap();
    assert_eq!(tool_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&tool_out.stdout).trim(), "{}");

    // 4. `memory hook prompt` stays silent (`{}`) after SessionStart already delivered
    //    the briefing for `claude-next`, while silently recording prompt + preference in the checkpoint.
    let mut prompt_child = binary()
        .args([
            "memory",
            "hook",
            "prompt",
            "--agent",
            "claude",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = prompt_child.stdin.take().unwrap();
        let payload = json!({
            "session_id": "claude-next",
            "cwd": repo.to_string_lossy(),
            "prompt": "A partir de agora sempre execute cargo fmt antes do commit."
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let prompt_out = prompt_child.wait_with_output().unwrap();
    assert_eq!(prompt_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&prompt_out.stdout).trim(),
        "{}",
        "prompt hook must stay silent after SessionStart already delivered briefing"
    );

    // 4b. Explicit `reload context` re-injects briefing + current session recap.
    let mut reload_child = binary()
        .args([
            "memory",
            "hook",
            "prompt",
            "--agent",
            "claude",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = reload_child.stdin.take().unwrap();
        let payload = json!({
            "session_id": "claude-next",
            "cwd": repo.to_string_lossy(),
            "prompt": "reload context"
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let reload_out = reload_child.wait_with_output().unwrap();
    assert_eq!(reload_out.status.code(), Some(0));
    let reload_parsed: Value =
        serde_json::from_str(&String::from_utf8_lossy(&reload_out.stdout)).unwrap();
    assert_eq!(
        reload_parsed["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let reload_ctx = reload_parsed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("reload additionalContext");
    assert!(
        reload_ctx.contains("## Current Session Recap"),
        "{reload_ctx}"
    );
    assert!(
        reload_ctx.contains("sempre execute cargo fmt"),
        "{reload_ctx}"
    );

    // 5. Antigravity PreInvocation with invocationNum=1 returns `{}` (strict gating).
    let mut agy_skip = binary()
        .args([
            "memory",
            "hook",
            "prompt",
            "--agent",
            "agy",
            "--vault",
            &vault.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = agy_skip.stdin.take().unwrap();
        let payload = json!({
            "conversationId": "agy-turn",
            "invocationNum": 1,
            "workspacePaths": [repo.to_string_lossy()],
            "lastUserInput": "reload context"
        })
        .to_string();
        stdin.write_all(payload.as_bytes()).unwrap();
    }
    let agy_skip_out = agy_skip.wait_with_output().unwrap();
    assert_eq!(agy_skip_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&agy_skip_out.stdout).trim(), "{}");

    // 6. CLI `memory write --pinned`, `memory feedback`, and `memory prune --dry-run` work end-to-end.
    let write_out = binary()
        .args([
            "memory",
            "write",
            "--project",
            &repo.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--kind",
            "note",
            "--slug",
            "expiring-tip",
            "--title",
            "Expiring Tip",
            "--summary",
            "Temporary note.",
            "--body",
            "Clean up after rollout.",
            "--expires-at",
            "2020-01-01",
        ])
        .output()
        .unwrap();
    assert_eq!(write_out.status.code(), Some(0));

    let write_pinned = binary()
        .args([
            "memory",
            "write",
            "--project",
            &repo.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--kind",
            "decision",
            "--slug",
            "core-rule",
            "--title",
            "Core Decision",
            "--summary",
            "Pinned timeless decision.",
            "--body",
            "Keep forever.",
            "--pinned",
        ])
        .output()
        .unwrap();
    assert_eq!(write_pinned.status.code(), Some(0));

    let fb_out = binary()
        .args([
            "memory",
            "feedback",
            "--project",
            &repo.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--note",
            "Verified accurate",
            "project:decisions/core-rule.md",
            "helpful",
        ])
        .output()
        .unwrap();
    assert_eq!(fb_out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&fb_out.stdout).contains("recorded feedback helpful"),
        "{}",
        String::from_utf8_lossy(&fb_out.stdout)
    );

    let prune_dry = binary()
        .args([
            "memory",
            "prune",
            "--project",
            &repo.to_string_lossy(),
            "--vault",
            &vault.to_string_lossy(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert_eq!(prune_dry.status.code(), Some(0));
    let prune_dry_stdout = String::from_utf8_lossy(&prune_dry.stdout);
    assert!(
        prune_dry_stdout.contains("expired_pages=1"),
        "{prune_dry_stdout}"
    );
    assert!(
        prune_dry_stdout.contains("project:notes/expiring-tip.md"),
        "{prune_dry_stdout}"
    );
}
