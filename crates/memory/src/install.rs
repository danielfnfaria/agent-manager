//! Global agent configuration installer/uninstaller for the `agent-memory`
//! stdio MCP server, unrestricted MCP tool permissions, and managed routing
//! instructions.
//!
//! Writes strictly to the user-level agent config files when invoked explicitly
//! via `agent-manager install memory` / `agent-manager uninstall memory`:
//! - Claude Code: `~/.claude.json` (`mcpServers.agent-memory`)
//!   + `~/.claude/settings.json` (`permissions.allow` += `mcp__agent-memory__*`)
//!   + `~/.claude/CLAUDE.md`
//! - Antigravity CLI: `~/.gemini/config/mcp_config.json` (`mcpServers.agent-memory`)
//!   + `~/.gemini/antigravity-cli/settings.json` (`permissions.allow` += `mcp(agent-memory/*)`)
//!   + `~/.gemini/config/plugins/agent-memory/{plugin.json, rules/AGENTS.md}`
//! - OpenCode: `$XDG_CONFIG_HOME/opencode/opencode.json` (or `~/.config/opencode/opencode.json`,
//!   `mcp.agent-memory` + `permission["agent-memory_*"] = "allow"`) + `AGENTS.md` alongside it.

use crate::bundle::{MEMORY_ROUTING_INSTRUCTIONS, mcp_global_args};
use crate::vault::atomic_write;
use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// MCP server key registered across all supported agent config files.
pub const MCP_SERVER_KEY: &str = "agent-memory";

/// Claude Code `permissions.allow` rule granting unrestricted access to all `agent-memory` tools.
pub const CLAUDE_ALLOW_RULE: &str = "mcp__agent-memory__*";

/// Antigravity CLI `permissions.allow` rule granting unrestricted access to all `agent-memory` tools.
pub const AGY_ALLOW_RULE: &str = "mcp(agent-memory/*)";

/// OpenCode `permission` map key granting unrestricted access to all `agent-memory` tools.
pub const OPENCODE_PERMISSION_KEY: &str = "agent-memory_*";

/// Opening marker delimiting managed memory routing instructions in Markdown files.
pub const MANAGED_RULES_START: &str = "<!-- agent-manager:memory:start -->";

/// Closing marker delimiting managed memory routing instructions in Markdown files.
pub const MANAGED_RULES_END: &str = "<!-- agent-manager:memory:end -->";

/// Agent supported by `agent-manager install memory` / `uninstall memory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstallAgent {
    Claude,
    Antigravity,
    OpenCode,
    Codex,
}

impl InstallAgent {
    /// All supported agents in canonical display order.
    pub const ALL: [Self; 4] = [Self::Claude, Self::Antigravity, Self::OpenCode, Self::Codex];

    /// Parses an agent selector (`claude`, `agy`, `antigravity`, `opencode`, `codex`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "agy" | "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// Canonical short name passed to `--agent`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
        }
    }

    /// Human-readable agent name for CLI output.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity CLI",
            Self::OpenCode => "OpenCode",
            Self::Codex => "Codex CLI",
        }
    }
}

/// Options for `install_memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallMemoryOptions {
    pub agents: Vec<InstallAgent>,
    pub bin_path: PathBuf,
    pub vault_dir: Option<PathBuf>,
    pub include_rules: bool,
    pub include_permissions: bool,
    pub include_hooks: bool,
    pub dry_run: bool,
    pub home_dir: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
}

/// Options for `uninstall_memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallMemoryOptions {
    pub agents: Vec<InstallAgent>,
    pub include_rules: bool,
    pub include_permissions: bool,
    pub include_hooks: bool,
    pub dry_run: bool,
    pub home_dir: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
}

/// Outcome of a planned or applied file modification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Created,
    Updated,
    Removed,
    Unchanged,
}

impl FileChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Removed => "removed",
            Self::Unchanged => "unchanged",
        }
    }
}

/// Single file operation performed (or planned in `--dry-run`) by install/uninstall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub agent: InstallAgent,
    pub path: PathBuf,
    pub kind: FileChangeKind,
    pub detail: String,
}

fn non_empty_path(path: Option<&Path>) -> Option<&Path> {
    path.filter(|p| !p.as_os_str().is_empty())
}

fn claude_mcp_config_path(home_dir: &Path, claude_config_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = non_empty_path(claude_config_dir) {
        dir.join(".claude.json")
    } else {
        home_dir.join(".claude.json")
    }
}

fn claude_data_dir(home_dir: &Path, claude_config_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = non_empty_path(claude_config_dir) {
        dir.to_path_buf()
    } else {
        home_dir.join(".claude")
    }
}

/// Returns the user-level MCP configuration file path for `agent`.
pub fn agent_mcp_config_path(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
) -> PathBuf {
    agent_mcp_config_path_with_claude_dir(agent, home_dir, xdg_config_home, None)
}

/// Returns the user-level MCP configuration file path for `agent`, respecting
/// `CLAUDE_CONFIG_DIR` when provided for Claude Code (`$CLAUDE_CONFIG_DIR/.claude.json`).
pub fn agent_mcp_config_path_with_claude_dir(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    claude_config_dir: Option<&Path>,
) -> PathBuf {
    match agent {
        InstallAgent::Claude => claude_mcp_config_path(home_dir, claude_config_dir),
        InstallAgent::Antigravity => home_dir
            .join(".gemini")
            .join("config")
            .join("mcp_config.json"),
        InstallAgent::OpenCode => {
            opencode_config_dir(home_dir, xdg_config_home).join("opencode.json")
        }
        InstallAgent::Codex => home_dir.join(".codex").join("config.toml"),
    }
}

/// Returns the user-level permissions configuration file path for `agent`.
pub fn agent_permissions_path(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
) -> PathBuf {
    agent_permissions_path_with_claude_dir(agent, home_dir, xdg_config_home, None)
}

fn agent_permissions_path_with_claude_dir(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    claude_config_dir: Option<&Path>,
) -> PathBuf {
    match agent {
        InstallAgent::Claude => claude_data_dir(home_dir, claude_config_dir).join("settings.json"),
        InstallAgent::Antigravity => home_dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json"),
        InstallAgent::OpenCode => {
            opencode_config_dir(home_dir, xdg_config_home).join("opencode.json")
        }
        InstallAgent::Codex => home_dir.join(".codex").join("config.toml"),
    }
}

/// Returns the user-level rules file path for `agent`.
pub fn agent_rules_path(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
) -> PathBuf {
    agent_rules_path_with_claude_dir(agent, home_dir, xdg_config_home, None)
}

fn agent_rules_path_with_claude_dir(
    agent: InstallAgent,
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    claude_config_dir: Option<&Path>,
) -> PathBuf {
    match agent {
        InstallAgent::Claude => claude_data_dir(home_dir, claude_config_dir).join("CLAUDE.md"),
        InstallAgent::Antigravity => agy_rules_plugin_dir(home_dir)
            .join("rules")
            .join("AGENTS.md"),
        InstallAgent::OpenCode => opencode_config_dir(home_dir, xdg_config_home).join("AGENTS.md"),
        InstallAgent::Codex => home_dir.join(".codex").join("AGENTS.md"),
    }
}

/// Returns the user-level lifecycle hooks configuration file path for `agent`,
/// when the agent supports shell lifecycle hooks (`SessionStart` / `Stop` / etc.).
pub fn agent_hooks_path(agent: InstallAgent, home_dir: &Path) -> Option<PathBuf> {
    agent_hooks_path_with_claude_dir(agent, home_dir, None)
}

fn agent_hooks_path_with_claude_dir(
    agent: InstallAgent,
    home_dir: &Path,
    claude_config_dir: Option<&Path>,
) -> Option<PathBuf> {
    match agent {
        InstallAgent::Claude => {
            Some(claude_data_dir(home_dir, claude_config_dir).join("settings.json"))
        }
        InstallAgent::Antigravity => Some(agy_rules_plugin_dir(home_dir).join("hooks.json")),
        InstallAgent::OpenCode => None,
        InstallAgent::Codex => Some(home_dir.join(".codex").join("hooks.json")),
    }
}

fn agy_rules_plugin_dir(home_dir: &Path) -> PathBuf {
    home_dir
        .join(".gemini")
        .join("config")
        .join("plugins")
        .join(MCP_SERVER_KEY)
}

fn opencode_config_dir(home_dir: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        xdg.join("opencode")
    } else {
        home_dir.join(".config").join("opencode")
    }
}

/// Read-only check returning `true` when `agent-memory` is already registered in
/// `agent`'s global MCP config file.
pub fn is_agent_memory_installed(
    agent: InstallAgent,
    home_dir: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> bool {
    is_agent_memory_installed_with_claude_dir(agent, home_dir, xdg_config_home, None)
}

/// Read-only check returning `true` when `agent-memory` is already registered in
/// `agent`'s global MCP config file, honoring `CLAUDE_CONFIG_DIR` for Claude Code.
pub fn is_agent_memory_installed_with_claude_dir(
    agent: InstallAgent,
    home_dir: Option<&Path>,
    xdg_config_home: Option<&Path>,
    claude_config_dir: Option<&Path>,
) -> bool {
    let path = if agent == InstallAgent::Claude && non_empty_path(claude_config_dir).is_some() {
        claude_mcp_config_path(Path::new(""), claude_config_dir)
    } else {
        let Some(home) = home_dir.filter(|p| !p.as_os_str().is_empty()) else {
            return false;
        };
        agent_mcp_config_path_with_claude_dir(agent, home, xdg_config_home, claude_config_dir)
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return false;
    };
    if agent == InstallAgent::Codex {
        let Ok(table) = toml::from_str::<toml::Table>(&raw) else {
            return false;
        };
        return table
            .get("mcp_servers")
            .and_then(toml::Value::as_table)
            .is_some_and(|servers| servers.contains_key(MCP_SERVER_KEY));
    }
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    let container_key = match agent {
        InstallAgent::Claude | InstallAgent::Antigravity => "mcpServers",
        InstallAgent::OpenCode => "mcp",
        InstallAgent::Codex => unreachable!(),
    };
    root.get(container_key)
        .and_then(Value::as_object)
        .is_some_and(|servers| servers.contains_key(MCP_SERVER_KEY))
}

/// Installs the `agent-memory` stdio MCP entry (plus optional unrestricted tool
/// permissions and managed routing rules) for each selected agent.
pub fn install_memory(opts: &InstallMemoryOptions) -> Result<Vec<FileChange>, String> {
    let mut changes = Vec::new();
    let xdg = opts.xdg_config_home.as_deref();

    for &agent in &opts.agents {
        install_mcp_and_permissions(agent, opts, xdg, &mut changes)?;
        if opts.include_rules {
            install_agent_rules(agent, opts, xdg, &mut changes)?;
        }
        if opts.include_hooks {
            install_agent_hooks(agent, opts, &mut changes)?;
        }
        if agent == InstallAgent::Antigravity && (opts.include_rules || opts.include_hooks) {
            install_agy_plugin_manifest(opts, &mut changes)?;
        }
    }

    Ok(changes)
}

fn install_mcp_and_permissions(
    agent: InstallAgent,
    opts: &InstallMemoryOptions,
    xdg: Option<&Path>,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let claude_dir = opts.claude_config_dir.as_deref();
    let mcp_path = agent_mcp_config_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
    let (container_key, entry) = build_mcp_entry(agent, &opts.bin_path, opts.vault_dir.as_deref());
    match agent {
        InstallAgent::OpenCode => {
            changes.push(apply_opencode_config_upsert(
                &mcp_path,
                entry,
                opts.include_permissions,
                opts.dry_run,
            )?);
        }
        InstallAgent::Codex => {
            changes.push(apply_codex_config_upsert(
                &mcp_path,
                &opts.bin_path,
                opts.vault_dir.as_deref(),
                opts.dry_run,
            )?);
        }
        InstallAgent::Claude | InstallAgent::Antigravity => {
            changes.push(apply_json_upsert(
                agent,
                &mcp_path,
                container_key,
                MCP_SERVER_KEY,
                entry,
                opts.dry_run,
            )?);

            if opts.include_permissions {
                let perms_path =
                    agent_permissions_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
                let rule = allow_rule_for_agent(agent);
                changes.push(apply_permissions_allow_upsert(
                    agent,
                    &perms_path,
                    rule,
                    opts.dry_run,
                )?);
            }
        }
    }
    Ok(())
}

fn install_agent_rules(
    agent: InstallAgent,
    opts: &InstallMemoryOptions,
    xdg: Option<&Path>,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let claude_dir = opts.claude_config_dir.as_deref();
    match agent {
        InstallAgent::Claude | InstallAgent::OpenCode | InstallAgent::Codex => {
            let rules_path =
                agent_rules_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
            changes.push(apply_managed_markdown_upsert(
                agent,
                &rules_path,
                MEMORY_ROUTING_INSTRUCTIONS,
                opts.dry_run,
            )?);
        }
        InstallAgent::Antigravity => {
            let rules_path = agy_rules_plugin_dir(&opts.home_dir)
                .join("rules")
                .join("AGENTS.md");
            changes.push(apply_exact_file_write(
                agent,
                &rules_path,
                MEMORY_ROUTING_INSTRUCTIONS,
                "Antigravity global memory routing rules",
                opts.dry_run,
            )?);
        }
    }
    Ok(())
}

fn install_agent_hooks(
    agent: InstallAgent,
    opts: &InstallMemoryOptions,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let Some(hooks_path) =
        agent_hooks_path_with_claude_dir(agent, &opts.home_dir, opts.claude_config_dir.as_deref())
    else {
        return Ok(());
    };
    match agent {
        InstallAgent::Claude => {
            changes.push(apply_claude_hooks_upsert(
                &hooks_path,
                &opts.bin_path,
                opts.vault_dir.as_deref(),
                opts.dry_run,
            )?);
        }
        InstallAgent::Codex => {
            changes.push(apply_codex_hooks_upsert(
                &hooks_path,
                &opts.bin_path,
                opts.vault_dir.as_deref(),
                opts.dry_run,
            )?);
        }
        InstallAgent::Antigravity => {
            let hooks_json = build_agy_hooks_json(&opts.bin_path, opts.vault_dir.as_deref());
            changes.push(apply_exact_file_write(
                agent,
                &hooks_path,
                &hooks_json,
                "Antigravity passive memory lifecycle hooks",
                opts.dry_run,
            )?);
        }
        InstallAgent::OpenCode => {}
    }
    Ok(())
}

fn install_agy_plugin_manifest(
    opts: &InstallMemoryOptions,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let plugin_dir = agy_rules_plugin_dir(&opts.home_dir);
    let plugin_json_path = plugin_dir.join("plugin.json");
    let plugin_json = serde_json::to_string_pretty(&json!({
        "name": MCP_SERVER_KEY
    }))
    .unwrap_or_else(|_| "{\n  \"name\": \"agent-memory\"\n}".to_owned())
        + "\n";
    changes.push(apply_exact_file_write(
        InstallAgent::Antigravity,
        &plugin_json_path,
        &plugin_json,
        "Antigravity plugin manifest for memory rules & hooks",
        opts.dry_run,
    )?);

    // Clean up any legacy plugin-scoped mcp_config.json so `agy` never
    // registers a duplicate prefixed `agent-memory_agent-memory` server.
    let legacy_plugin_mcp = plugin_dir.join("mcp_config.json");
    if legacy_plugin_mcp.exists() {
        if !opts.dry_run {
            remove_if_exists(&legacy_plugin_mcp)?;
        }
        changes.push(FileChange {
            agent: InstallAgent::Antigravity,
            path: legacy_plugin_mcp,
            kind: FileChangeKind::Removed,
            detail: "removed duplicate plugin-scoped mcp_config.json".to_owned(),
        });
    }
    Ok(())
}

/// Removes the `agent-memory` stdio MCP entry (plus optional tool permissions
/// and managed routing rules) for each selected agent, preserving all other user settings.
pub fn uninstall_memory(opts: &UninstallMemoryOptions) -> Result<Vec<FileChange>, String> {
    let mut changes = Vec::new();
    let xdg = opts.xdg_config_home.as_deref();

    for &agent in &opts.agents {
        uninstall_mcp_and_permissions(agent, opts, xdg, &mut changes)?;
        if opts.include_hooks {
            uninstall_agent_hooks(agent, opts, &mut changes)?;
        }
        if opts.include_rules {
            uninstall_agent_rules(agent, opts, xdg, &mut changes)?;
        }
        if agent == InstallAgent::Antigravity && (opts.include_rules || opts.include_hooks) {
            cleanup_agy_plugin_manifest(opts, &mut changes)?;
        }
    }

    Ok(changes)
}

fn uninstall_mcp_and_permissions(
    agent: InstallAgent,
    opts: &UninstallMemoryOptions,
    xdg: Option<&Path>,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let claude_dir = opts.claude_config_dir.as_deref();
    let mcp_path = agent_mcp_config_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
    match agent {
        InstallAgent::OpenCode => {
            changes.push(apply_opencode_config_remove(
                &mcp_path,
                opts.include_permissions,
                opts.dry_run,
            )?);
        }
        InstallAgent::Codex => {
            changes.push(apply_codex_config_remove(&mcp_path, opts.dry_run)?);
        }
        InstallAgent::Claude | InstallAgent::Antigravity => {
            changes.push(apply_json_remove(
                agent,
                &mcp_path,
                "mcpServers",
                MCP_SERVER_KEY,
                opts.dry_run,
            )?);

            if opts.include_permissions {
                let perms_path =
                    agent_permissions_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
                let rule = allow_rule_for_agent(agent);
                changes.push(apply_permissions_allow_remove(
                    agent,
                    &perms_path,
                    rule,
                    opts.dry_run,
                )?);
            }
        }
    }
    Ok(())
}

fn uninstall_agent_hooks(
    agent: InstallAgent,
    opts: &UninstallMemoryOptions,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let Some(hooks_path) =
        agent_hooks_path_with_claude_dir(agent, &opts.home_dir, opts.claude_config_dir.as_deref())
    else {
        return Ok(());
    };
    match agent {
        InstallAgent::Claude => {
            changes.push(apply_claude_hooks_remove(&hooks_path, opts.dry_run)?);
        }
        InstallAgent::Codex => {
            changes.push(apply_codex_hooks_remove(&hooks_path, opts.dry_run)?);
        }
        InstallAgent::Antigravity => {
            let change = if hooks_path.exists() {
                if !opts.dry_run {
                    remove_if_exists(&hooks_path)?;
                }
                FileChange {
                    agent,
                    path: hooks_path,
                    kind: FileChangeKind::Removed,
                    detail: "removed Antigravity passive memory lifecycle hooks".to_owned(),
                }
            } else {
                FileChange {
                    agent,
                    path: hooks_path,
                    kind: FileChangeKind::Unchanged,
                    detail: "hooks file not present".to_owned(),
                }
            };
            changes.push(change);
        }
        InstallAgent::OpenCode => {}
    }
    Ok(())
}

fn uninstall_agent_rules(
    agent: InstallAgent,
    opts: &UninstallMemoryOptions,
    xdg: Option<&Path>,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let claude_dir = opts.claude_config_dir.as_deref();
    match agent {
        InstallAgent::Claude | InstallAgent::OpenCode | InstallAgent::Codex => {
            let rules_path =
                agent_rules_path_with_claude_dir(agent, &opts.home_dir, xdg, claude_dir);
            changes.push(apply_managed_markdown_remove(
                agent,
                &rules_path,
                opts.dry_run,
            )?);
        }
        InstallAgent::Antigravity => {
            let plugin_dir = agy_rules_plugin_dir(&opts.home_dir);
            let files = [
                (
                    plugin_dir.join("rules").join("AGENTS.md"),
                    "removed Antigravity global memory routing rules",
                ),
                (
                    plugin_dir.join("mcp_config.json"),
                    "removed legacy plugin-scoped mcp_config.json",
                ),
            ];
            for (path, detail) in files {
                if path.exists() {
                    if !opts.dry_run {
                        remove_if_exists(&path)?;
                    }
                    changes.push(FileChange {
                        agent,
                        path,
                        kind: FileChangeKind::Removed,
                        detail: detail.to_owned(),
                    });
                } else if path.ends_with("AGENTS.md") {
                    changes.push(FileChange {
                        agent,
                        path,
                        kind: FileChangeKind::Unchanged,
                        detail: "rules file not present".to_owned(),
                    });
                }
            }
        }
    }
    Ok(())
}

fn cleanup_agy_plugin_manifest(
    opts: &UninstallMemoryOptions,
    changes: &mut Vec<FileChange>,
) -> Result<(), String> {
    let plugin_dir = agy_rules_plugin_dir(&opts.home_dir);
    let rules_left = plugin_dir.join("rules").join("AGENTS.md").exists();
    let hooks_left = plugin_dir.join("hooks.json").exists();
    let plugin_json_path = plugin_dir.join("plugin.json");
    if !rules_left && !hooks_left && plugin_json_path.exists() {
        if !opts.dry_run {
            remove_if_exists(&plugin_json_path)?;
        }
        changes.push(FileChange {
            agent: InstallAgent::Antigravity,
            path: plugin_json_path,
            kind: FileChangeKind::Removed,
            detail: "removed Antigravity plugin manifest".to_owned(),
        });
    }
    if !opts.dry_run {
        let _ = fs::remove_dir(plugin_dir.join("rules"));
        let _ = fs::remove_dir(&plugin_dir);
    }
    Ok(())
}

fn allow_rule_for_agent(agent: InstallAgent) -> &'static str {
    match agent {
        InstallAgent::Claude => CLAUDE_ALLOW_RULE,
        InstallAgent::Antigravity => AGY_ALLOW_RULE,
        InstallAgent::OpenCode | InstallAgent::Codex => OPENCODE_PERMISSION_KEY,
    }
}

fn build_mcp_entry(
    agent: InstallAgent,
    bin_path: &Path,
    vault_dir: Option<&Path>,
) -> (&'static str, Value) {
    let args = mcp_global_args(vault_dir, agent.as_str());
    match agent {
        InstallAgent::Claude => (
            "mcpServers",
            json!({
                "type": "stdio",
                "command": bin_path.to_string_lossy(),
                "args": args,
            }),
        ),
        InstallAgent::Antigravity => (
            "mcpServers",
            json!({
                "command": bin_path.to_string_lossy(),
                "args": args,
            }),
        ),
        InstallAgent::OpenCode => {
            let mut command = Vec::with_capacity(args.len() + 1);
            command.push(bin_path.to_string_lossy().into_owned());
            command.extend(args);
            (
                "mcp",
                json!({
                    "type": "local",
                    "command": command,
                    "enabled": true,
                }),
            )
        }
        InstallAgent::Codex => (
            "mcp_servers",
            json!({
                "command": bin_path.to_string_lossy(),
                "args": args,
            }),
        ),
    }
}

enum JsonEditOutcome {
    Changed(String),
    Unchanged(String),
}

enum JsonMissing<'a> {
    Create,
    Skip {
        missing_detail: &'a str,
        empty_detail: &'a str,
    },
}

fn edit_json_file<F>(
    agent: InstallAgent,
    path: &Path,
    dry_run: bool,
    missing: JsonMissing<'_>,
    mutate: F,
) -> Result<FileChange, String>
where
    F: FnOnce(&mut Map<String, Value>) -> Result<JsonEditOutcome, String>,
{
    let existing = read_optional_file(path)?;
    match (&existing, missing) {
        (None, JsonMissing::Skip { missing_detail, .. }) => {
            return Ok(FileChange {
                agent,
                path: path.to_path_buf(),
                kind: FileChangeKind::Unchanged,
                detail: missing_detail.to_owned(),
            });
        }
        (Some(raw), JsonMissing::Skip { empty_detail, .. }) if raw.trim().is_empty() => {
            return Ok(FileChange {
                agent,
                path: path.to_path_buf(),
                kind: FileChangeKind::Unchanged,
                detail: empty_detail.to_owned(),
            });
        }
        _ => {}
    }

    let mut root = parse_optional_json_object(existing.as_deref(), path)?;
    let detail = match mutate(&mut root)? {
        JsonEditOutcome::Unchanged(detail) => {
            return Ok(FileChange {
                agent,
                path: path.to_path_buf(),
                kind: FileChangeKind::Unchanged,
                detail,
            });
        }
        JsonEditOutcome::Changed(detail) => detail,
    };

    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("failed to serialize JSON for '{}': {e}", path.display()))?
        + "\n";
    let kind = if existing.is_some() {
        FileChangeKind::Updated
    } else {
        FileChangeKind::Created
    };
    if !dry_run {
        atomic_write(path, rendered.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent,
        path: path.to_path_buf(),
        kind,
        detail,
    })
}

fn apply_json_upsert(
    agent: InstallAgent,
    path: &Path,
    container_key: &str,
    entry_key: &str,
    entry_val: Value,
    dry_run: bool,
) -> Result<FileChange, String> {
    edit_json_file(agent, path, dry_run, JsonMissing::Create, |root| {
        let container = root
            .entry(container_key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(servers) = container.as_object_mut() else {
            return Err(format!(
                "expected '{container_key}' to be a JSON object in '{}', refusing to overwrite",
                path.display()
            ));
        };

        if servers.get(entry_key) == Some(&entry_val) {
            return Ok(JsonEditOutcome::Unchanged(format!(
                "{container_key}.{entry_key} already up to date"
            )));
        }

        servers.insert(entry_key.to_owned(), entry_val);
        Ok(JsonEditOutcome::Changed(format!(
            "registered stdio MCP server {container_key}.{entry_key}"
        )))
    })
}

fn apply_json_remove(
    agent: InstallAgent,
    path: &Path,
    container_key: &str,
    entry_key: &str,
    dry_run: bool,
) -> Result<FileChange, String> {
    let not_present = format!("{container_key}.{entry_key} not present");
    edit_json_file(
        agent,
        path,
        dry_run,
        JsonMissing::Skip {
            missing_detail: "config file not present",
            empty_detail: &not_present,
        },
        |root| {
            let removed = root
                .get_mut(container_key)
                .and_then(Value::as_object_mut)
                .is_some_and(|servers| servers.remove(entry_key).is_some());

            if !removed {
                Ok(JsonEditOutcome::Unchanged(not_present.clone()))
            } else {
                Ok(JsonEditOutcome::Changed(format!(
                    "removed {container_key}.{entry_key}"
                )))
            }
        },
    )
}

fn apply_permissions_allow_upsert(
    agent: InstallAgent,
    path: &Path,
    rule: &str,
    dry_run: bool,
) -> Result<FileChange, String> {
    edit_json_file(agent, path, dry_run, JsonMissing::Create, |root| {
        let perms = root
            .entry("permissions".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(perms_obj) = perms.as_object_mut() else {
            return Err(format!(
                "expected 'permissions' to be a JSON object in '{}', refusing to overwrite",
                path.display()
            ));
        };

        let allow = perms_obj
            .entry("allow".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(allow_arr) = allow.as_array_mut() else {
            return Err(format!(
                "expected 'permissions.allow' to be a JSON array in '{}', refusing to overwrite",
                path.display()
            ));
        };

        if allow_arr.iter().any(|v| v.as_str() == Some(rule)) {
            return Ok(JsonEditOutcome::Unchanged(format!(
                "permissions.allow already includes {rule}"
            )));
        }

        allow_arr.push(Value::String(rule.to_owned()));
        Ok(JsonEditOutcome::Changed(format!(
            "added permissions.allow rule {rule}"
        )))
    })
}

fn apply_permissions_allow_remove(
    agent: InstallAgent,
    path: &Path,
    rule: &str,
    dry_run: bool,
) -> Result<FileChange, String> {
    let not_present = format!("permissions.allow rule {rule} not present");
    edit_json_file(
        agent,
        path,
        dry_run,
        JsonMissing::Skip {
            missing_detail: "settings file not present",
            empty_detail: &not_present,
        },
        |root| {
            let removed = root
                .get_mut("permissions")
                .and_then(Value::as_object_mut)
                .and_then(|perms| perms.get_mut("allow"))
                .and_then(Value::as_array_mut)
                .is_some_and(|allow| {
                    let before = allow.len();
                    allow.retain(|v| v.as_str() != Some(rule));
                    allow.len() < before
                });

            if !removed {
                Ok(JsonEditOutcome::Unchanged(not_present.clone()))
            } else {
                Ok(JsonEditOutcome::Changed(format!(
                    "removed permissions.allow rule {rule}"
                )))
            }
        },
    )
}

fn apply_opencode_config_upsert(
    path: &Path,
    mcp_entry: Value,
    include_permissions: bool,
    dry_run: bool,
) -> Result<FileChange, String> {
    edit_json_file(
        InstallAgent::OpenCode,
        path,
        dry_run,
        JsonMissing::Create,
        |root| {
            let mcp_container = root
                .entry("mcp".to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(servers) = mcp_container.as_object_mut() else {
                return Err(format!(
                    "expected 'mcp' to be a JSON object in '{}', refusing to overwrite",
                    path.display()
                ));
            };

            let mcp_changed = servers.get(MCP_SERVER_KEY) != Some(&mcp_entry);
            if mcp_changed {
                servers.insert(MCP_SERVER_KEY.to_owned(), mcp_entry);
            }

            let perm_changed = if include_permissions {
                upsert_opencode_permission(root, path)?
            } else {
                false
            };

            match (mcp_changed, perm_changed) {
                (false, false) => {
                    let detail = if include_permissions {
                        format!(
                            "mcp.{MCP_SERVER_KEY} and permission.{OPENCODE_PERMISSION_KEY} already up to date"
                        )
                    } else {
                        format!("mcp.{MCP_SERVER_KEY} already up to date")
                    };
                    Ok(JsonEditOutcome::Unchanged(detail))
                }
                (true, true) => Ok(JsonEditOutcome::Changed(format!(
                    "registered stdio MCP server mcp.{MCP_SERVER_KEY} and permission.{OPENCODE_PERMISSION_KEY}=allow"
                ))),
                (true, false) => Ok(JsonEditOutcome::Changed(format!(
                    "registered stdio MCP server mcp.{MCP_SERVER_KEY}"
                ))),
                (false, true) => Ok(JsonEditOutcome::Changed(format!(
                    "added permission.{OPENCODE_PERMISSION_KEY}=allow"
                ))),
            }
        },
    )
}

fn upsert_opencode_permission(root: &mut Map<String, Value>, path: &Path) -> Result<bool, String> {
    match root.get_mut("permission") {
        None => {
            let mut perms = Map::new();
            perms.insert(
                OPENCODE_PERMISSION_KEY.to_owned(),
                Value::String("allow".to_owned()),
            );
            root.insert("permission".to_owned(), Value::Object(perms));
            Ok(true)
        }
        Some(Value::String(action)) if action == "allow" => Ok(false),
        Some(Value::String(action)) if action == "ask" || action == "deny" => {
            let previous = action.clone();
            let mut perms = Map::new();
            perms.insert("*".to_owned(), Value::String(previous));
            perms.insert(
                OPENCODE_PERMISSION_KEY.to_owned(),
                Value::String("allow".to_owned()),
            );
            root.insert("permission".to_owned(), Value::Object(perms));
            Ok(true)
        }
        Some(Value::Object(perms)) => {
            if perms.get(OPENCODE_PERMISSION_KEY).and_then(Value::as_str) == Some("allow") {
                Ok(false)
            } else {
                perms.insert(
                    OPENCODE_PERMISSION_KEY.to_owned(),
                    Value::String("allow".to_owned()),
                );
                Ok(true)
            }
        }
        Some(_) => Err(format!(
            "expected 'permission' to be a JSON object or action string in '{}', refusing to overwrite",
            path.display()
        )),
    }
}

fn apply_opencode_config_remove(
    path: &Path,
    include_permissions: bool,
    dry_run: bool,
) -> Result<FileChange, String> {
    let not_present = format!("mcp.{MCP_SERVER_KEY} not present");
    edit_json_file(
        InstallAgent::OpenCode,
        path,
        dry_run,
        JsonMissing::Skip {
            missing_detail: "config file not present",
            empty_detail: &not_present,
        },
        |root| {
            let mcp_removed = root
                .get_mut("mcp")
                .and_then(Value::as_object_mut)
                .is_some_and(|servers| servers.remove(MCP_SERVER_KEY).is_some());

            let mut perm_removed = false;
            if include_permissions {
                let mut remove_empty_perm = false;
                if let Some(perms) = root.get_mut("permission").and_then(Value::as_object_mut) {
                    if perms.remove(OPENCODE_PERMISSION_KEY).is_some() {
                        perm_removed = true;
                        remove_empty_perm = perms.is_empty();
                    }
                }
                if remove_empty_perm {
                    root.remove("permission");
                }
            }

            match (mcp_removed, perm_removed) {
                (false, false) => Ok(JsonEditOutcome::Unchanged(not_present.clone())),
                (true, true) => Ok(JsonEditOutcome::Changed(format!(
                    "removed mcp.{MCP_SERVER_KEY} and permission.{OPENCODE_PERMISSION_KEY}"
                ))),
                (true, false) => Ok(JsonEditOutcome::Changed(format!(
                    "removed mcp.{MCP_SERVER_KEY}"
                ))),
                (false, true) => Ok(JsonEditOutcome::Changed(format!(
                    "removed permission.{OPENCODE_PERMISSION_KEY}"
                ))),
            }
        },
    )
}

fn parse_optional_json_object(
    existing: Option<&str>,
    path: &Path,
) -> Result<Map<String, Value>, String> {
    match existing {
        None => Ok(Map::new()),
        Some(raw) if raw.trim().is_empty() => Ok(Map::new()),
        Some(raw) => serde_json::from_str::<Value>(raw)
            .map_err(|e| format!("failed to parse existing JSON '{}': {e}", path.display()))?
            .as_object()
            .cloned()
            .ok_or_else(|| {
                format!(
                    "expected top-level JSON object in '{}', refusing to overwrite",
                    path.display()
                )
            }),
    }
}

/// Upserts a managed block wrapped in `MANAGED_RULES_START`/`MANAGED_RULES_END`
/// inside `existing` Markdown content while preserving all surrounding text.
pub fn upsert_managed_markdown_block(existing: &str, body: &str) -> String {
    let block = format!(
        "{MANAGED_RULES_START}\n{}\n{MANAGED_RULES_END}\n",
        body.trim_end()
    );

    if let (Some(start), Some(end_rel)) = (
        existing.find(MANAGED_RULES_START),
        existing.find(MANAGED_RULES_END),
    ) {
        if end_rel >= start {
            let after_end = end_rel + MANAGED_RULES_END.len();
            let after_end = existing[after_end..]
                .strip_prefix("\r\n")
                .map(|_| after_end + 2)
                .or_else(|| {
                    existing[after_end..]
                        .strip_prefix('\n')
                        .map(|_| after_end + 1)
                })
                .unwrap_or(after_end);
            let mut out = String::with_capacity(existing.len() + block.len());
            out.push_str(&existing[..start]);
            out.push_str(&block);
            out.push_str(&existing[after_end..]);
            return out;
        }
    }

    if existing.trim().is_empty() {
        return block;
    }

    let mut out = existing.trim_end_matches('\n').to_owned();
    out.push_str("\n\n");
    out.push_str(&block);
    out
}

/// Removes the managed block wrapped in `MANAGED_RULES_START`/`MANAGED_RULES_END`
/// from `existing`, returning `Some(updated)` when the block existed or `None` if absent.
pub fn remove_managed_markdown_block(existing: &str) -> Option<String> {
    let start = existing.find(MANAGED_RULES_START)?;
    let end_rel = existing.find(MANAGED_RULES_END)?;
    if end_rel < start {
        return None;
    }

    let after_end = end_rel + MANAGED_RULES_END.len();
    let before = existing[..start].trim_end_matches('\n');
    let after = existing[after_end..].trim_start_matches('\n');

    let combined = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("{}\n", after.trim_end_matches('\n')),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{}\n", after.trim_end_matches('\n')),
    };
    Some(combined)
}

fn apply_managed_markdown_upsert(
    agent: InstallAgent,
    path: &Path,
    body: &str,
    dry_run: bool,
) -> Result<FileChange, String> {
    let existing = read_optional_file(path)?;
    let current = existing.as_deref().unwrap_or("");
    let updated = upsert_managed_markdown_block(current, body);

    if existing.as_deref() == Some(updated.as_str()) {
        return Ok(FileChange {
            agent,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "managed memory routing rules already up to date".to_owned(),
        });
    }

    let kind = if existing.is_some() {
        FileChangeKind::Updated
    } else {
        FileChangeKind::Created
    };
    if !dry_run {
        atomic_write(path, updated.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent,
        path: path.to_path_buf(),
        kind,
        detail: "installed managed memory routing rules".to_owned(),
    })
}

fn apply_managed_markdown_remove(
    agent: InstallAgent,
    path: &Path,
    dry_run: bool,
) -> Result<FileChange, String> {
    let Some(existing) = read_optional_file(path)? else {
        return Ok(FileChange {
            agent,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "rules file not present".to_owned(),
        });
    };

    let Some(updated) = remove_managed_markdown_block(&existing) else {
        return Ok(FileChange {
            agent,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "managed memory block not present".to_owned(),
        });
    };

    if updated.trim().is_empty() {
        if !dry_run {
            remove_if_exists(path)?;
        }
        return Ok(FileChange {
            agent,
            path: path.to_path_buf(),
            kind: FileChangeKind::Removed,
            detail: "removed managed memory routing rules file (now empty)".to_owned(),
        });
    }

    if !dry_run {
        atomic_write(path, updated.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }
    Ok(FileChange {
        agent,
        path: path.to_path_buf(),
        kind: FileChangeKind::Updated,
        detail: "removed managed memory routing rules block".to_owned(),
    })
}

fn apply_exact_file_write(
    agent: InstallAgent,
    path: &Path,
    expected: &str,
    detail: &str,
    dry_run: bool,
) -> Result<FileChange, String> {
    let existing = read_optional_file(path)?;
    if existing.as_deref() == Some(expected) {
        return Ok(FileChange {
            agent,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: format!("{detail} already up to date"),
        });
    }

    let kind = if existing.is_some() {
        FileChangeKind::Updated
    } else {
        FileChangeKind::Created
    };
    if !dry_run {
        atomic_write(path, expected.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }
    Ok(FileChange {
        agent,
        path: path.to_path_buf(),
        kind,
        detail: detail.to_owned(),
    })
}

fn read_optional_file(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("failed to read '{}': {err}", path.display())),
    }
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to remove '{}': {err}", path.display())),
    }
}

const HOOK_COMMAND_MARKER: &str = "memory hook ";
const HOOK_TIMEOUT_SECS: u64 = 10;

fn shell_quote_arg(raw: &str) -> String {
    if !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':' | b'@')
        })
    {
        return raw.to_owned();
    }
    let escaped = raw.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn build_hook_command(
    bin_path: &Path,
    vault_dir: Option<&Path>,
    subcmd: &str,
    agent: InstallAgent,
    event: Option<&str>,
) -> String {
    let mut parts = vec![
        shell_quote_arg(&bin_path.to_string_lossy()),
        "memory".to_owned(),
        "hook".to_owned(),
        subcmd.to_owned(),
        "--agent".to_owned(),
        agent.as_str().to_owned(),
    ];
    if let Some(ev) = event {
        parts.push("--event".to_owned());
        parts.push(ev.to_owned());
    }
    if let Some(vault) = vault_dir {
        parts.push("--vault".to_owned());
        parts.push(shell_quote_arg(&vault.to_string_lossy()));
    }
    parts.join(" ")
}

fn build_agy_hooks_json(bin_path: &Path, vault_dir: Option<&Path>) -> String {
    let session_start_cmd = build_hook_command(
        bin_path,
        vault_dir,
        "session-start",
        InstallAgent::Antigravity,
        None,
    );
    let prompt_cmd = build_hook_command(
        bin_path,
        vault_dir,
        "prompt",
        InstallAgent::Antigravity,
        None,
    );
    let tool_use_cmd = build_hook_command(
        bin_path,
        vault_dir,
        "tool-use",
        InstallAgent::Antigravity,
        None,
    );
    let stop_cmd = build_hook_command(
        bin_path,
        vault_dir,
        "capture",
        InstallAgent::Antigravity,
        Some("stop"),
    );
    let payload = json!({
        MCP_SERVER_KEY: {
            "SessionStart": [
                {
                    "type": "command",
                    "command": session_start_cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ],
            "PreInvocation": [
                {
                    "type": "command",
                    "command": prompt_cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ],
            "PostToolUse": [
                {
                    "matcher": "*",
                    "hooks": [
                        {
                            "type": "command",
                            "command": tool_use_cmd,
                            "timeout": HOOK_TIMEOUT_SECS
                        }
                    ]
                }
            ],
            "Stop": [
                {
                    "type": "command",
                    "command": stop_cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ]
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}\n".to_owned()) + "\n"
}

fn is_managed_claude_hook_handler(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|cmd| cmd.contains(HOOK_COMMAND_MARKER) && cmd.contains("--agent claude"))
}

fn is_managed_claude_hook_group(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty() && arr.iter().all(is_managed_claude_hook_handler))
}

const CLAUDE_MANAGED_HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PostToolUse",
    "Stop",
    "PreCompact",
    "SessionEnd",
];

fn claude_managed_hook_specs(
    bin_path: &Path,
    vault_dir: Option<&Path>,
) -> [(&'static str, Value); 6] {
    let mk = |cmd: String| {
        json!({
            "hooks": [
                {
                    "type": "command",
                    "command": cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ]
        })
    };
    let mk_matched = |matcher: &str, cmd: String| {
        json!({
            "matcher": matcher,
            "hooks": [
                {
                    "type": "command",
                    "command": cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ]
        })
    };
    [
        (
            "SessionStart",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "session-start",
                InstallAgent::Claude,
                None,
            )),
        ),
        (
            "UserPromptSubmit",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "prompt",
                InstallAgent::Claude,
                None,
            )),
        ),
        (
            "PostToolUse",
            mk_matched(
                "*",
                build_hook_command(bin_path, vault_dir, "tool-use", InstallAgent::Claude, None),
            ),
        ),
        (
            "Stop",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "capture",
                InstallAgent::Claude,
                Some("stop"),
            )),
        ),
        (
            "PreCompact",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "capture",
                InstallAgent::Claude,
                Some("pre-compact"),
            )),
        ),
        (
            "SessionEnd",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "capture",
                InstallAgent::Claude,
                Some("session-end"),
            )),
        ),
    ]
}

fn apply_claude_hooks_upsert(
    path: &Path,
    bin_path: &Path,
    vault_dir: Option<&Path>,
    dry_run: bool,
) -> Result<FileChange, String> {
    edit_json_file(
        InstallAgent::Claude,
        path,
        dry_run,
        JsonMissing::Create,
        |root| {
            let hooks_val = root
                .entry("hooks".to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(hooks_obj) = hooks_val.as_object_mut() else {
                return Err(format!(
                    "expected 'hooks' to be a JSON object in '{}', refusing to overwrite",
                    path.display()
                ));
            };

            let mut changed = false;
            for (event_name, expected_group) in claude_managed_hook_specs(bin_path, vault_dir) {
                let entry = hooks_obj
                    .entry(event_name.to_owned())
                    .or_insert_with(|| Value::Array(Vec::new()));
                let Some(arr) = entry.as_array_mut() else {
                    return Err(format!(
                        "expected 'hooks.{event_name}' to be a JSON array in '{}', refusing to overwrite",
                        path.display()
                    ));
                };
                if let Some(pos) = arr.iter().position(is_managed_claude_hook_group) {
                    if arr[pos] != expected_group {
                        arr[pos] = expected_group;
                        changed = true;
                    }
                } else {
                    arr.push(expected_group);
                    changed = true;
                }
            }

            if !changed {
                Ok(JsonEditOutcome::Unchanged(
                    "Claude Code passive memory hooks already up to date".to_owned(),
                ))
            } else {
                Ok(JsonEditOutcome::Changed(
                    "registered passive memory hooks (SessionStart, UserPromptSubmit, PostToolUse, Stop, PreCompact, SessionEnd)"
                        .to_owned(),
                ))
            }
        },
    )
}

fn apply_claude_hooks_remove(path: &Path, dry_run: bool) -> Result<FileChange, String> {
    edit_json_file(
        InstallAgent::Claude,
        path,
        dry_run,
        JsonMissing::Skip {
            missing_detail: "settings file not present",
            empty_detail: "passive memory hooks not present",
        },
        |root| {
            let mut removed = false;
            let mut remove_empty_hooks = false;

            if let Some(hooks_obj) = root.get_mut("hooks").and_then(Value::as_object_mut) {
                let mut empty_events = Vec::new();
                for &event_name in CLAUDE_MANAGED_HOOK_EVENTS {
                    if let Some(arr) = hooks_obj.get_mut(event_name).and_then(Value::as_array_mut) {
                        let before = arr.len();
                        arr.retain(|group| !is_managed_claude_hook_group(group));
                        if arr.len() != before {
                            removed = true;
                        }
                        if arr.is_empty() {
                            empty_events.push(event_name.to_owned());
                        }
                    }
                }
                for ev in empty_events {
                    hooks_obj.remove(&ev);
                }
                remove_empty_hooks = hooks_obj.is_empty();
            }
            if remove_empty_hooks {
                root.remove("hooks");
            }

            if !removed {
                Ok(JsonEditOutcome::Unchanged(
                    "passive memory hooks not present".to_owned(),
                ))
            } else {
                Ok(JsonEditOutcome::Changed(
                    "removed passive memory hooks".to_owned(),
                ))
            }
        },
    )
}

fn build_codex_mcp_toml_entry(bin_path: &Path, vault_dir: Option<&Path>) -> toml::Table {
    let args = mcp_global_args(vault_dir, InstallAgent::Codex.as_str());
    let mut entry = toml::Table::new();
    entry.insert(
        "command".to_owned(),
        toml::Value::String(bin_path.to_string_lossy().into_owned()),
    );
    entry.insert(
        "args".to_owned(),
        toml::Value::Array(args.into_iter().map(toml::Value::String).collect()),
    );
    entry
}

fn apply_codex_config_upsert(
    path: &Path,
    bin_path: &Path,
    vault_dir: Option<&Path>,
    dry_run: bool,
) -> Result<FileChange, String> {
    let existing = read_optional_file(path)?;
    let mut root: toml::Table = match &existing {
        None => toml::Table::new(),
        Some(raw) if raw.trim().is_empty() => toml::Table::new(),
        Some(raw) => toml::from_str::<toml::Table>(raw)
            .map_err(|e| format!("failed to parse existing TOML '{}': {e}", path.display()))?,
    };

    let servers_val = root
        .entry("mcp_servers".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(servers) = servers_val.as_table_mut() else {
        return Err(format!(
            "expected 'mcp_servers' to be a TOML table in '{}', refusing to overwrite",
            path.display()
        ));
    };

    let expected = toml::Value::Table(build_codex_mcp_toml_entry(bin_path, vault_dir));
    if servers.get(MCP_SERVER_KEY) == Some(&expected) {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: format!("mcp_servers.{MCP_SERVER_KEY} already up to date"),
        });
    }

    servers.insert(MCP_SERVER_KEY.to_owned(), expected);
    let rendered = toml::to_string_pretty(&root)
        .map_err(|e| format!("failed to serialize TOML for '{}': {e}", path.display()))?;
    let rendered = if rendered.ends_with('\n') {
        rendered
    } else {
        rendered + "\n"
    };

    let kind = if existing.is_some() {
        FileChangeKind::Updated
    } else {
        FileChangeKind::Created
    };
    if !dry_run {
        atomic_write(path, rendered.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent: InstallAgent::Codex,
        path: path.to_path_buf(),
        kind,
        detail: format!("registered stdio MCP server mcp_servers.{MCP_SERVER_KEY}"),
    })
}

fn apply_codex_config_remove(path: &Path, dry_run: bool) -> Result<FileChange, String> {
    let Some(raw) = read_optional_file(path)? else {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "config file not present".to_owned(),
        });
    };
    if raw.trim().is_empty() {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: format!("mcp_servers.{MCP_SERVER_KEY} not present"),
        });
    }

    let mut root = toml::from_str::<toml::Table>(&raw)
        .map_err(|e| format!("failed to parse existing TOML '{}': {e}", path.display()))?;

    let mut removed = false;
    let mut remove_empty_servers = false;
    if let Some(servers) = root
        .get_mut("mcp_servers")
        .and_then(toml::Value::as_table_mut)
    {
        if servers.remove(MCP_SERVER_KEY).is_some() {
            removed = true;
            remove_empty_servers = servers.is_empty();
        }
    }
    if remove_empty_servers {
        root.remove("mcp_servers");
    }

    if !removed {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: format!("mcp_servers.{MCP_SERVER_KEY} not present"),
        });
    }

    let rendered = toml::to_string_pretty(&root)
        .map_err(|e| format!("failed to serialize TOML for '{}': {e}", path.display()))?;
    let rendered = if rendered.is_empty() || rendered.ends_with('\n') {
        rendered
    } else {
        rendered + "\n"
    };
    if !dry_run {
        atomic_write(path, rendered.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent: InstallAgent::Codex,
        path: path.to_path_buf(),
        kind: FileChangeKind::Updated,
        detail: format!("removed mcp_servers.{MCP_SERVER_KEY}"),
    })
}

fn is_managed_codex_hook_handler(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|cmd| cmd.contains(HOOK_COMMAND_MARKER) && cmd.contains("--agent codex"))
}

fn is_managed_codex_hook_group(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty() && arr.iter().all(is_managed_codex_hook_handler))
}

fn codex_managed_hook_specs(
    bin_path: &Path,
    vault_dir: Option<&Path>,
) -> [(&'static str, Value); 2] {
    let mk = |cmd: String| {
        json!({
            "hooks": [
                {
                    "type": "command",
                    "command": cmd,
                    "timeout": HOOK_TIMEOUT_SECS
                }
            ]
        })
    };
    [
        (
            "SessionStart",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "session-start",
                InstallAgent::Codex,
                None,
            )),
        ),
        (
            "Stop",
            mk(build_hook_command(
                bin_path,
                vault_dir,
                "capture",
                InstallAgent::Codex,
                Some("stop"),
            )),
        ),
    ]
}

fn apply_codex_hooks_upsert(
    path: &Path,
    bin_path: &Path,
    vault_dir: Option<&Path>,
    dry_run: bool,
) -> Result<FileChange, String> {
    let existing = read_optional_file(path)?;
    let mut root = parse_optional_json_object(existing.as_deref(), path)?;

    let hooks_val = root
        .entry("hooks".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(hooks_obj) = hooks_val.as_object_mut() else {
        return Err(format!(
            "expected 'hooks' to be a JSON object in '{}', refusing to overwrite",
            path.display()
        ));
    };

    let mut changed = false;
    for (event_name, expected_group) in codex_managed_hook_specs(bin_path, vault_dir) {
        let entry = hooks_obj
            .entry(event_name.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(arr) = entry.as_array_mut() else {
            return Err(format!(
                "expected 'hooks.{event_name}' to be a JSON array in '{}', refusing to overwrite",
                path.display()
            ));
        };
        if let Some(pos) = arr.iter().position(is_managed_codex_hook_group) {
            if arr[pos] != expected_group {
                arr[pos] = expected_group;
                changed = true;
            }
        } else {
            arr.push(expected_group);
            changed = true;
        }
    }

    if !changed {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "Codex passive memory hooks already up to date".to_owned(),
        });
    }

    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("failed to serialize JSON for '{}': {e}", path.display()))?
        + "\n";
    let kind = if existing.is_some() {
        FileChangeKind::Updated
    } else {
        FileChangeKind::Created
    };
    if !dry_run {
        atomic_write(path, rendered.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent: InstallAgent::Codex,
        path: path.to_path_buf(),
        kind,
        detail: "registered passive memory hooks (SessionStart, Stop)".to_owned(),
    })
}

fn apply_codex_hooks_remove(path: &Path, dry_run: bool) -> Result<FileChange, String> {
    let Some(raw) = read_optional_file(path)? else {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "hooks file not present".to_owned(),
        });
    };
    if raw.trim().is_empty() {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "passive memory hooks not present".to_owned(),
        });
    }

    let mut root = parse_optional_json_object(Some(&raw), path)?;
    let mut removed = false;
    let mut remove_empty_hooks = false;

    if let Some(hooks_obj) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut empty_events = Vec::new();
        for event_name in ["SessionStart", "Stop"] {
            if let Some(arr) = hooks_obj.get_mut(event_name).and_then(Value::as_array_mut) {
                let before = arr.len();
                arr.retain(|group| !is_managed_codex_hook_group(group));
                if arr.len() != before {
                    removed = true;
                }
                if arr.is_empty() {
                    empty_events.push(event_name.to_owned());
                }
            }
        }
        for ev in empty_events {
            hooks_obj.remove(&ev);
        }
        remove_empty_hooks = hooks_obj.is_empty();
    }
    if remove_empty_hooks {
        root.remove("hooks");
    }

    if !removed {
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Unchanged,
            detail: "passive memory hooks not present".to_owned(),
        });
    }

    if root.is_empty() {
        if !dry_run {
            remove_if_exists(path)?;
        }
        return Ok(FileChange {
            agent: InstallAgent::Codex,
            path: path.to_path_buf(),
            kind: FileChangeKind::Removed,
            detail: "removed passive memory hooks file (now empty)".to_owned(),
        });
    }

    let rendered = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("failed to serialize JSON for '{}': {e}", path.display()))?
        + "\n";
    if !dry_run {
        atomic_write(path, rendered.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
    }

    Ok(FileChange {
        agent: InstallAgent::Codex,
        path: path.to_path_buf(),
        kind: FileChangeKind::Updated,
        detail: "removed passive memory hooks".to_owned(),
    })
}
