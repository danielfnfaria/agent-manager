//! Tmux orchestration for `agent-manager launch <claude|agy|opencode>`.
//!
//! Launches the target CLI agent inside tmux with a compact footer split running
//! `agent-manager` attached to that specific session. Strictly read-only on disk;
//! skips duplicate MCP injection when `agent-memory` is already installed in the
//! agent's user config (via `agent-manager install memory`).

use crate::cli::{DEFAULT_LAUNCH_LOG_LINES, LaunchAgent, LaunchOptions, TmuxPopupOptions};
use monitor::discovery::snapshot_session_ids_sources;
use monitor::nodes_codex::default_codex_root;
use monitor::opencode::default_opencode_root;
use monitor::tui::config::config_from_environment;
use monitor::tui::event_loop::is_pid_alive;
use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default tmux prefix key bound to toggle the monitor footer (`prefix + a`).
pub const DEFAULT_TOGGLE_KEY: &str = "a";
/// Default tmux prefix key bound to open the floating agent-flow popup (`prefix + A`).
pub const DEFAULT_POPUP_KEY: &str = "A";
/// Default tmux prefix key bound to toggle the tmux status bar (`prefix + b`).
pub const DEFAULT_STATUS_KEY: &str = "b";
/// Default refresh interval (seconds) for the live `tmux-status` widget.
pub const DEFAULT_STATUS_INTERVAL_SECS: u16 = 2;
/// Minimum `status-right-length` ensured when wiring the `tmux-status` widget so it isn't truncated.
const MIN_STATUS_RIGHT_LENGTH: u16 = 160;
/// `status-left-length` for the dedicated standalone `launch` status bar.
const DEDICATED_STATUS_LEFT_LENGTH: u16 = 48;
/// Base dark charcoal bar style for dedicated standalone `launch` sessions.
const DEDICATED_STATUS_STYLE: &str = "bg=colour235,fg=colour252";
/// Minimal window tab format shown only when a standalone session has >1 window.
const DEDICATED_WINDOW_STATUS_CURRENT_FORMAT: &str = "#[fg=colour255,bg=colour238,bold]#{?#{>:#{session_windows},1}, #I:#W ,}#[fg=colour252,bg=colour235,nobold]";
const DEDICATED_WINDOW_STATUS_FORMAT: &str =
    "#[fg=colour245,bg=colour235]#{?#{>:#{session_windows},1}, #I:#W ,}";
/// Default steady-state footer height when logs are enabled (`--logs`, default).
pub const DEFAULT_LOGS_FOOTER_HEIGHT: u16 = 13;
/// Default steady-state footer height when `--boxes-only` is set.
pub const DEFAULT_BOXES_FOOTER_HEIGHT: u16 = 10;
/// Cap on `--exclude-session` arguments to stay comfortably under tmux's `IMSG_MAXSIZE`.
pub const MAX_EXCLUDE_SESSIONS: usize = 64;
/// Minimum rows reserved for the agent pane above the footer.
const MIN_AGENT_ROWS: u16 = 12;
/// Maximum share (percent) of terminal height given to the initial footer split.
const MAX_FOOTER_RATIO_PCT: u16 = 45;
/// Maximum unforced initial footer height.
const MAX_INITIAL_FOOTER_ROWS: u16 = 24;
/// Safe byte budget for caller environment overrides added to a single tmux
/// `new-session` / `new-window` command, staying well below tmux's `IMSG_MAXSIZE` (16 KiB).
const MAX_TMUX_CREATE_ENV_BYTES: usize = 10_000;

// Per-pane tmux user options used by `agent-manager tmux-toggle`.
const OPT_AGENT_PANE: &str = "@am_agent_pane";
const OPT_FOOTER_PANE: &str = "@am_footer_pane";
const OPT_HEIGHT: &str = "@am_height";
const OPT_CWD: &str = "@am_cwd";
const OPT_MONITOR_ARGV: &str = "@am_monitor_argv";
const OPT_WATCH_PID: &str = "@am_watch_pid";
const OPT_SESSION_ID: &str = "@am_session_id";
const OPT_MEMORY_ENABLED: &str = "@am_memory";
const OPT_VAULT_DIR: &str = "@am_vault";

/// How the spawned footer monitor binds to the launched agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionBinding {
    /// Wait for and attach to a specific session identifier (`--session <id> --wait`).
    ExplicitSession(String),
    /// Attach to the project's most recent session or wait until one appears (`--wait`).
    LatestInProject,
    /// Wait for a newly created/updated session after `after_ms`, ignoring `exclude_sessions`.
    WaitNew {
        after_ms: i64,
        exclude_sessions: Vec<String>,
    },
}

/// Planned agent arguments and monitor binding produced before spawning tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrelationPlan {
    pub agent_args: Vec<String>,
    pub binding: SessionBinding,
}

/// How memory MCP integration was applied for a launched agent session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MemoryInjectionMode {
    #[default]
    Disabled,
    /// Already installed globally via `agent-manager install memory`; no duplicate injection needed.
    InstalledGlobal,
    /// Ephemerally injected via CLI flag or env var for this launch only.
    Ephemeral,
    /// Antigravity requires global MCP installation (`agent-manager install memory --agent agy`).
    MissingGlobalInstall,
}

/// Result of applying memory integration for a launched agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryLaunchInjection {
    pub agent_args: Vec<String>,
    pub extra_agent_env: Vec<(String, String)>,
    pub mode: MemoryInjectionMode,
}

const fn to_install_agent(agent: LaunchAgent) -> memory::InstallAgent {
    match agent {
        LaunchAgent::Claude => memory::InstallAgent::Claude,
        LaunchAgent::Antigravity => memory::InstallAgent::Antigravity,
        LaunchAgent::OpenCode => memory::InstallAgent::OpenCode,
        LaunchAgent::Codex => memory::InstallAgent::Codex,
    }
}

/// Applies MCP memory injection to `base_agent_args` for `agent`.
///
/// Strictly read-only on disk:
/// - When `already_installed` is `true` and memory was not explicitly disabled,
///   skips duplicate MCP/prompt injection and reports `InstalledGlobal`.
/// - When `memory_enabled` is `false` and not installed globally, returns
///   `base_agent_args` unchanged with `Disabled`.
/// - When `memory_enabled` is `true` and not installed globally, applies ephemeral
///   injection for Claude Code (`--mcp-config` + `--append-system-prompt`) and
///   OpenCode (`OPENCODE_CONFIG_CONTENT`), or reports `MissingGlobalInstall` for
///   Antigravity (`agy` does not discover workspace-level `.agents/mcp_config.json`).
#[allow(clippy::too_many_arguments)]
pub fn apply_memory_launch_injection(
    agent: LaunchAgent,
    base_agent_args: &[String],
    memory_enabled: bool,
    already_installed: bool,
    monitor_bin: &Path,
    project_dir: &Path,
    vault_dir: Option<&Path>,
    existing_opencode_env: Option<&str>,
) -> MemoryLaunchInjection {
    if already_installed && memory_enabled {
        return MemoryLaunchInjection {
            agent_args: base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::InstalledGlobal,
        };
    }

    if !memory_enabled {
        return MemoryLaunchInjection {
            agent_args: base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::Disabled,
        };
    }

    match agent {
        LaunchAgent::Claude => {
            let mcp_json = memory::build_claude_mcp_json(monitor_bin, project_dir, vault_dir);
            let mut agent_args = Vec::with_capacity(base_agent_args.len() + 4);
            agent_args.push("--mcp-config".to_owned());
            agent_args.push(mcp_json);
            agent_args.push("--append-system-prompt".to_owned());
            agent_args.push(memory::MEMORY_ROUTING_INSTRUCTIONS.to_owned());
            agent_args.extend(base_agent_args.iter().cloned());
            MemoryLaunchInjection {
                agent_args,
                extra_agent_env: Vec::new(),
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
        LaunchAgent::OpenCode => {
            let config_json = memory::build_opencode_config_json(
                monitor_bin,
                project_dir,
                vault_dir,
                existing_opencode_env,
            );
            MemoryLaunchInjection {
                agent_args: base_agent_args.to_vec(),
                extra_agent_env: vec![("OPENCODE_CONFIG_CONTENT".to_owned(), config_json)],
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
        LaunchAgent::Antigravity => MemoryLaunchInjection {
            agent_args: base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::MissingGlobalInstall,
        },
        LaunchAgent::Codex => {
            let mut agent_args =
                memory::build_codex_mcp_config_overrides(monitor_bin, project_dir, vault_dir);
            agent_args.extend(base_agent_args.iter().cloned());
            MemoryLaunchInjection {
                agent_args,
                extra_agent_env: Vec::new(),
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
    }
}

/// Environment variables forwarded into new tmux panes (`-e KEY=VAL`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForwardedEnv {
    pub path: Option<String>,
    pub colorterm: Option<String>,
    pub home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub xdg_config_home: Option<String>,
}

impl ForwardedEnv {
    pub fn from_current_env() -> Self {
        Self {
            path: std::env::var("PATH").ok().filter(|s| !s.is_empty()),
            colorterm: std::env::var("COLORTERM").ok().filter(|s| !s.is_empty()),
            home: std::env::var("HOME").ok().filter(|s| !s.is_empty()),
            xdg_data_home: std::env::var("XDG_DATA_HOME")
                .ok()
                .filter(|s| !s.is_empty()),
            xdg_config_home: std::env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }

    fn push_tmux_flags(&self, args: &mut Vec<String>) {
        for (key, val) in [
            ("PATH", &self.path),
            ("COLORTERM", &self.colorterm),
            ("HOME", &self.home),
            ("XDG_DATA_HOME", &self.xdg_data_home),
            ("XDG_CONFIG_HOME", &self.xdg_config_home),
        ] {
            if let Some(v) = val {
                args.push("-e".to_owned());
                args.push(format!("{key}={v}"));
            }
        }
    }

    fn emits_key(&self, key: &str) -> bool {
        match key {
            "PATH" => self.path.is_some(),
            "COLORTERM" => self.colorterm.is_some(),
            "HOME" => self.home.is_some(),
            "XDG_DATA_HOME" => self.xdg_data_home.is_some(),
            "XDG_CONFIG_HOME" => self.xdg_config_home.is_some(),
            _ => false,
        }
    }
}

/// Entry parsed from `tmux show-environment` (`KEY=VAL` or `-KEY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxEnvEntry {
    Set(String),
    Removed,
}

/// Returns `true` when `key` is a valid POSIX shell environment variable name.
fn is_valid_env_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Returns `true` for tmux/terminal/shell-internal variables that must never be
/// overridden or unset when propagating the caller's environment into a tmux pane.
pub fn is_tmux_managed_env_key(key: &str) -> bool {
    matches!(
        key,
        "TMUX"
            | "TMUX_PANE"
            | "TERM"
            | "TERM_PROGRAM"
            | "TERM_PROGRAM_VERSION"
            | "SHLVL"
            | "PWD"
            | "OLDPWD"
            | "_"
            | "LINES"
            | "COLUMNS"
    )
}

/// Returns `true` for environment variable names likely holding credentials/secrets,
/// used strictly to redact values in `--dry-run` previews.
pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "PRIVATE_KEY",
        "ACCESS_KEY",
        "AUTH_KEY",
        "CREDENTIAL",
        "COOKIE",
        "BEARER",
        "SIGNING_KEY",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
        || upper.ends_with("_PAT")
}

/// Parses `tmux show-environment` stdout (`KEY=VAL` or `-KEY`) into a deterministic map.
pub fn parse_tmux_show_environment(raw: &str) -> BTreeMap<String, TmuxEnvEntry> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        if let Some(removed) = line.strip_prefix('-') {
            if is_valid_env_key(removed) {
                map.insert(removed.to_owned(), TmuxEnvEntry::Removed);
            }
        } else if let Some((key, val)) = line.split_once('=') {
            if is_valid_env_key(key) {
                map.insert(key.to_owned(), TmuxEnvEntry::Set(val.to_owned()));
            }
        }
    }
    map
}

/// Resolves the effective environment a newly created tmux pane would inherit before
/// `-e` overrides by starting from `global` (`show-environment -g`) and overlaying
/// optional `session` (`show-environment`) entries.
pub fn resolve_effective_tmux_env(
    global: &BTreeMap<String, TmuxEnvEntry>,
    session: Option<&BTreeMap<String, TmuxEnvEntry>>,
) -> BTreeMap<String, String> {
    let mut resolved = BTreeMap::new();
    for (k, entry) in global {
        if let TmuxEnvEntry::Set(v) = entry {
            resolved.insert(k.clone(), v.clone());
        }
    }
    if let Some(sess) = session {
        for (k, entry) in sess {
            match entry {
                TmuxEnvEntry::Set(v) => {
                    resolved.insert(k.clone(), v.clone());
                }
                TmuxEnvEntry::Removed => {
                    resolved.remove(k);
                }
            }
        }
    }
    resolved
}

/// Caller environment delta to synchronize into a launched tmux agent pane (and, for
/// standalone `new-session` launches, into the newly created session's environment)
/// so the active shell profile (e.g. `ACTIVE_PROFILE`, `GIT_SSH_COMMAND`, `AWS_*`,
/// `KUBECONFIG`, `GH_TOKEN`, etc.) is preserved without leaking stale tmux server vars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentEnvSync {
    pub set_vars: Vec<(String, String)>,
    pub unset_vars: Vec<String>,
}

impl AgentEnvSync {
    pub fn is_empty(&self) -> bool {
        self.set_vars.is_empty() && self.unset_vars.is_empty()
    }

    /// Computes the exact delta between `caller_env` and an existing `tmux_env`,
    /// excluding tmux-managed internals and keys overridden by `extra_agent_env`.
    ///
    /// When `tmux_env` is `None` (no running tmux server yet), returns an empty sync
    /// because `tmux new-session` starts the server inheriting `caller_env` directly.
    pub fn compute(
        caller_env: &BTreeMap<String, String>,
        tmux_env: Option<&BTreeMap<String, String>>,
        extra_agent_env: &[(String, String)],
    ) -> Self {
        let Some(tmux_env) = tmux_env else {
            return Self::default();
        };
        let extra_keys: HashSet<&str> = extra_agent_env.iter().map(|(k, _)| k.as_str()).collect();

        let mut set_vars = Vec::new();
        for (k, v) in caller_env {
            if !is_valid_env_key(k) || is_tmux_managed_env_key(k) || extra_keys.contains(k.as_str())
            {
                continue;
            }
            if tmux_env.get(k).map(String::as_str) != Some(v.as_str()) {
                set_vars.push((k.clone(), v.clone()));
            }
        }

        let mut unset_vars = Vec::new();
        for k in tmux_env.keys() {
            if !is_valid_env_key(k) || is_tmux_managed_env_key(k) || extra_keys.contains(k.as_str())
            {
                continue;
            }
            if !caller_env.contains_key(k) {
                unset_vars.push(k.clone());
            }
        }

        Self {
            set_vars,
            unset_vars,
        }
    }

    /// Selects the `-e KEY=VAL` pairs (skipping keys already emitted by `forwarded`) and
    /// `-u KEY` unset names that fit safely within `max_bytes` so tmux never hits `IMSG_MAXSIZE`.
    fn budgeted_pane_overrides<'a>(
        &'a self,
        forwarded: &ForwardedEnv,
        max_bytes: usize,
    ) -> (Vec<(&'a str, &'a str)>, Vec<String>) {
        let filtered_sets: Vec<(&'a str, &'a str)> = self
            .set_vars
            .iter()
            .filter(|(k, _)| !forwarded.emits_key(k))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let unset_cost = |k: &str| k.len() + 6;
        let set_cost = |k: &str, v: &str| k.len() + v.len() + 6;

        let total_bytes: usize = filtered_sets
            .iter()
            .map(|(k, v)| set_cost(k, v))
            .sum::<usize>()
            + self.unset_vars.iter().map(|k| unset_cost(k)).sum::<usize>();

        if total_bytes <= max_bytes {
            return (filtered_sets, self.unset_vars.clone());
        }

        let mut used = 0usize;
        let mut chosen_unsets = Vec::new();
        for k in &self.unset_vars {
            let cost = unset_cost(k);
            if used + cost <= max_bytes {
                used += cost;
                chosen_unsets.push(k.clone());
            }
        }

        // Pack smaller overrides first so compact profile/auth vars are never crowded out
        // by multi-kilobyte variables (e.g. LS_COLORS / TERMCAP), then restore key order.
        let mut by_size = filtered_sets;
        by_size.sort_by_key(|(k, v)| (set_cost(k, v), *k));
        let mut chosen_sets = Vec::new();
        for (k, v) in by_size {
            let cost = set_cost(k, v);
            if used + cost <= max_bytes {
                used += cost;
                chosen_sets.push((k, v));
            }
        }
        chosen_sets.sort_by_key(|(k, _)| *k);

        (chosen_sets, chosen_unsets)
    }
}

/// Builds strictly session-scoped `tmux set-environment -t <session_id> ...` commands
/// (never `-g`) so future panes/windows created inside a standalone `launch` session
/// inherit the caller's active profile instead of the tmux server's global environment.
pub fn build_session_env_commands(session_id: &str, sync: &AgentEnvSync) -> Vec<Vec<String>> {
    let mut cmds = Vec::with_capacity(sync.set_vars.len() + sync.unset_vars.len());
    for (key, val) in &sync.set_vars {
        cmds.push(vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            session_id.to_owned(),
            "--".to_owned(),
            key.clone(),
            val.clone(),
        ]);
    }
    for key in &sync.unset_vars {
        cmds.push(vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            session_id.to_owned(),
            "-r".to_owned(),
            "--".to_owned(),
            key.clone(),
        ]);
    }
    cmds
}

/// Generates an RFC 4122 UUIDv4 using `/dev/urandom` (read-only).
pub fn generate_uuid_v4() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(&mut bytes)?;
    Ok(format_uuid_v4(bytes))
}

/// Formats 16 random bytes as an RFC 4122 version 4, variant 1 UUID string.
pub fn format_uuid_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Returns `true` when `s` is a canonical 36-character hyphenated UUID.
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if *ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Clamps a target footer height safely against `available_rows` (window or pane height),
/// reserving [`MIN_AGENT_ROWS`] + 1 border row for the agent pane and capping at
/// [`MAX_FOOTER_RATIO_PCT`]%.
pub fn clamp_footer_height(target: u16, available_rows: u16) -> u16 {
    let max_by_agent = available_rows.saturating_sub(MIN_AGENT_ROWS + 1);
    let max_by_ratio = available_rows.saturating_mul(MAX_FOOTER_RATIO_PCT) / 100;
    let absolute_max = available_rows.saturating_sub(2).max(1);
    let cap = max_by_agent.min(max_by_ratio).max(4).min(absolute_max);
    target.min(cap).max(1)
}

/// Computes the initial footer split height, clamped safely against `term_rows`.
pub fn compute_initial_height(opts: &LaunchOptions, term_rows: u16) -> u16 {
    let target = if let Some(explicit) = opts.height {
        explicit
    } else if opts.boxes_only {
        DEFAULT_BOXES_FOOTER_HEIGHT
    } else {
        // border(2) + legend(1) + solo mascot card(4) + optional ruler(1 when log_lines >= 4) + log_lines,
        // floored at MIN_OUTLINE_HEIGHT (10) so the outer border is preserved without an initial bounce.
        let log_block = opts
            .log_lines
            .saturating_add(u16::from(opts.log_lines >= 4));
        7u16.saturating_add(log_block)
            .clamp(DEFAULT_BOXES_FOOTER_HEIGHT, MAX_INITIAL_FOOTER_ROWS)
    };
    clamp_footer_height(target, term_rows)
}

/// Inspects forwarded `user_args` and decides how to correlate the launched agent
/// with the footer `agent-manager`.
pub fn plan_correlation<F>(
    agent: LaunchAgent,
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
    uuid_gen: F,
) -> CorrelationPlan
where
    F: FnOnce() -> String,
{
    match agent {
        LaunchAgent::Claude => plan_claude_correlation(user_args, now_ms, snapshot_ids, uuid_gen),
        LaunchAgent::Antigravity => plan_agy_correlation(user_args, now_ms, snapshot_ids),
        LaunchAgent::OpenCode => plan_opencode_correlation(user_args, now_ms, snapshot_ids),
        LaunchAgent::Codex => plan_codex_correlation(user_args, now_ms, snapshot_ids),
    }
}

fn capped_excludes(snapshot_ids: &[String]) -> Vec<String> {
    snapshot_ids
        .iter()
        .take(MAX_EXCLUDE_SESSIONS)
        .cloned()
        .collect()
}

fn plan_claude_correlation<F>(
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
    uuid_gen: F,
) -> CorrelationPlan
where
    F: FnOnce() -> String,
{
    let mut explicit_session_id: Option<String> = None;
    let mut has_resume = false;
    let mut resume_value: Option<String> = None;
    let mut has_continue = false;
    let mut has_fork = false;

    let mut i = 0;
    while i < user_args.len() {
        let arg = user_args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--session-id" {
            if let Some(val) = user_args.get(i + 1) {
                explicit_session_id = Some(val.clone());
                i += 2;
                continue;
            }
        } else if let Some(val) = arg.strip_prefix("--session-id=") {
            if !val.is_empty() {
                explicit_session_id = Some(val.to_owned());
            }
        } else if arg == "--fork-session" {
            has_fork = true;
        } else if arg == "-c" || arg == "--continue" {
            has_continue = true;
        } else if arg == "-r" || arg == "--resume" {
            has_resume = true;
            if let Some(next) = user_args.get(i + 1) {
                if !next.starts_with('-') {
                    resume_value = Some(next.clone());
                    i += 2;
                    continue;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--resume=") {
            has_resume = true;
            if !val.is_empty() {
                resume_value = Some(val.to_owned());
            }
        }
        i += 1;
    }

    if let Some(id) = explicit_session_id {
        return CorrelationPlan {
            agent_args: user_args.to_vec(),
            binding: SessionBinding::ExplicitSession(id),
        };
    }

    if has_fork {
        return CorrelationPlan {
            agent_args: user_args.to_vec(),
            binding: SessionBinding::WaitNew {
                after_ms: now_ms,
                exclude_sessions: capped_excludes(snapshot_ids),
            },
        };
    }

    if has_resume {
        let binding = match resume_value {
            Some(ref id) if is_uuid(id) => SessionBinding::ExplicitSession(id.clone()),
            _ => SessionBinding::WaitNew {
                after_ms: now_ms,
                exclude_sessions: Vec::new(),
            },
        };
        return CorrelationPlan {
            agent_args: user_args.to_vec(),
            binding,
        };
    }

    if has_continue {
        return CorrelationPlan {
            agent_args: user_args.to_vec(),
            binding: SessionBinding::LatestInProject,
        };
    }

    // Fresh Claude session: assign a deterministic UUIDv4 up front.
    let uuid = uuid_gen();
    let mut agent_args = Vec::with_capacity(user_args.len() + 2);
    agent_args.push("--session-id".to_owned());
    agent_args.push(uuid.clone());
    agent_args.extend(user_args.iter().cloned());
    CorrelationPlan {
        agent_args,
        binding: SessionBinding::ExplicitSession(uuid),
    }
}

fn plan_agy_correlation(
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
) -> CorrelationPlan {
    let mut explicit_id: Option<String> = None;
    let mut has_resume = false;
    let mut has_continue = false;

    let mut i = 0;
    while i < user_args.len() {
        let arg = user_args[i].as_str();
        if arg == "--" {
            break;
        }
        if matches!(arg, "-r" | "--resume" | "--conversation") {
            if matches!(arg, "-r" | "--resume") {
                has_resume = true;
            }
            if let Some(val) = user_args.get(i + 1) {
                if !val.starts_with('-') {
                    explicit_id = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
        } else if let Some(val) = arg
            .strip_prefix("--resume=")
            .or_else(|| arg.strip_prefix("--conversation="))
        {
            if arg.starts_with("--resume=") {
                has_resume = true;
            }
            if !val.is_empty() {
                explicit_id = Some(val.to_owned());
            }
        } else if arg == "-c" || arg == "--continue" {
            has_continue = true;
        }
        i += 1;
    }

    let binding = if let Some(id) = explicit_id {
        SessionBinding::ExplicitSession(id)
    } else if has_resume {
        SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: Vec::new(),
        }
    } else if has_continue {
        SessionBinding::LatestInProject
    } else {
        SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: capped_excludes(snapshot_ids),
        }
    };

    CorrelationPlan {
        agent_args: user_args.to_vec(),
        binding,
    }
}

fn plan_opencode_correlation(
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
) -> CorrelationPlan {
    let mut explicit_id: Option<String> = None;
    let mut has_continue = false;
    let mut has_fork = false;

    let mut i = 0;
    while i < user_args.len() {
        let arg = user_args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--fork" {
            has_fork = true;
        } else if arg == "-c" || arg == "--continue" {
            has_continue = true;
        } else if arg == "-s" || arg == "--session" {
            if let Some(val) = user_args.get(i + 1) {
                if !val.starts_with('-') {
                    explicit_id = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--session=") {
            if !val.is_empty() {
                explicit_id = Some(val.to_owned());
            }
        }
        i += 1;
    }

    let binding = if has_fork {
        SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: capped_excludes(snapshot_ids),
        }
    } else if let Some(id) = explicit_id {
        SessionBinding::ExplicitSession(id)
    } else if has_continue {
        SessionBinding::LatestInProject
    } else {
        SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: capped_excludes(snapshot_ids),
        }
    };

    CorrelationPlan {
        agent_args: user_args.to_vec(),
        binding,
    }
}

fn plan_codex_correlation(
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
) -> CorrelationPlan {
    // Scan past global Codex flags (`-c`, `-m`, `-p`, `-s`, `-C`, `-a`, `-i`, etc.)
    // to detect `codex resume ...` or `codex fork ...`.
    let value_flags = [
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "--env",
        "-i",
        "--image",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
        "-a",
        "--ask-for-approval",
    ];
    let mut subcommand: Option<&str> = None;
    let mut sub_idx = 0usize;
    let mut i = 0usize;
    while i < user_args.len() {
        let arg = user_args[i].as_str();
        if arg == "--" {
            break;
        }
        if value_flags.contains(&arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        subcommand = Some(arg);
        sub_idx = i + 1;
        break;
    }

    let binding = match subcommand {
        Some("resume") => {
            let mut has_last = false;
            let mut explicit_id: Option<String> = None;
            let mut j = sub_idx;
            while j < user_args.len() {
                let arg = user_args[j].as_str();
                if arg == "--" {
                    break;
                }
                if arg == "--last" {
                    has_last = true;
                    j += 1;
                    continue;
                }
                if value_flags.contains(&arg) {
                    j += 2;
                    continue;
                }
                if arg.starts_with('-') {
                    j += 1;
                    continue;
                }
                if explicit_id.is_none() && is_uuid(arg) {
                    explicit_id = Some(arg.to_owned());
                }
                break;
            }
            if let Some(id) = explicit_id {
                SessionBinding::ExplicitSession(id)
            } else if has_last {
                SessionBinding::LatestInProject
            } else {
                // Interactive `codex resume` picker: wait for whichever session updates next.
                SessionBinding::WaitNew {
                    after_ms: now_ms,
                    exclude_sessions: Vec::new(),
                }
            }
        }
        // Fresh `codex` or `codex fork` creates a new rollout file.
        _ => SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: capped_excludes(snapshot_ids),
        },
    };

    CorrelationPlan {
        agent_args: user_args.to_vec(),
        binding,
    }
}

/// Builds the CLI arguments passed to the `agent-manager` footer pane.
pub fn build_monitor_args(
    opts: &LaunchOptions,
    binding: &SessionBinding,
    watch_pid: Option<u32>,
    agent_pane: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--source".to_owned(),
        opts.agent.source_flag().to_owned(),
        "--project".to_owned(),
        opts.current_dir.to_string_lossy().into_owned(),
    ];
    if opts.boxes_only {
        args.push("--boxes-only".to_owned());
    } else {
        args.push("--logs".to_owned());
    }
    args.push("--log-lines".to_owned());
    args.push(opts.log_lines.to_string());

    match binding {
        SessionBinding::ExplicitSession(id) => {
            args.push("--session".to_owned());
            args.push(id.clone());
            args.push("--wait".to_owned());
        }
        SessionBinding::LatestInProject => {
            args.push("--wait".to_owned());
        }
        SessionBinding::WaitNew {
            after_ms,
            exclude_sessions,
        } => {
            args.push("--wait-new".to_owned());
            args.push("--after".to_owned());
            args.push(after_ms.to_string());
            for id in exclude_sessions {
                args.push("--exclude-session".to_owned());
                args.push(id.clone());
            }
        }
    }

    if !opts.no_follow {
        args.push("--follow".to_owned());
    }
    if opts.auto_resize {
        args.push("--tmux-auto-resize".to_owned());
    }
    if let Some(pane) = agent_pane.filter(|s| !s.is_empty()) {
        args.push("--tmux-agent-pane".to_owned());
        args.push(pane.to_owned());
    }
    if let Some(pid) = watch_pid {
        args.push("--watch-pid".to_owned());
        args.push(pid.to_string());
    }
    args
}

/// Builds the CLI arguments for an ad-hoc footer monitor spawned by `tmux-toggle`
/// on an ordinary (non-launched) tmux pane.
pub fn build_adhoc_monitor_args(
    cwd: &Path,
    agent_pane: &str,
    watch_pid: Option<u32>,
) -> Vec<String> {
    let mut args = vec![
        "--source".to_owned(),
        "auto".to_owned(),
        "--project".to_owned(),
        cwd.to_string_lossy().into_owned(),
        "--logs".to_owned(),
        "--log-lines".to_owned(),
        DEFAULT_LAUNCH_LOG_LINES.to_string(),
        "--wait".to_owned(),
        "--follow".to_owned(),
        "--tmux-auto-resize".to_owned(),
        "--tmux-agent-pane".to_owned(),
        agent_pane.to_owned(),
    ];
    if let Some(pid) = watch_pid {
        args.push("--watch-pid".to_owned());
        args.push(pid.to_string());
    }
    args
}

/// Adapts saved `@am_monitor_argv` (from `launch`) for a floating popup:
/// strips split-only flags (`--logs`, `--log-lines`, `--tmux-auto-resize`,
/// `--tmux-agent-pane`, `--tmux-pane`) and enforces `--boxes-only` so the
/// popup always opens showing only the agent flow (press `b` inside for logs).
pub fn adapt_monitor_args_for_popup(saved_args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(saved_args.len() + 1);
    let mut iter = saved_args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--logs" | "--boxes-only" | "--tmux-auto-resize" => {}
            "--log-lines" | "--tmux-agent-pane" | "--tmux-pane" => {
                let _ = iter.next();
            }
            _ => out.push(arg.clone()),
        }
    }
    out.push("--boxes-only".to_owned());
    out
}

/// Builds CLI arguments for an ad-hoc floating popup opened on an ordinary
/// (non-launched) tmux pane: starts in `--boxes-only` (agent flow only; `b` toggles logs).
pub fn build_adhoc_popup_monitor_args(cwd: &Path, watch_pid: Option<u32>) -> Vec<String> {
    let mut args = vec![
        "--source".to_owned(),
        "auto".to_owned(),
        "--project".to_owned(),
        cwd.to_string_lossy().into_owned(),
        "--boxes-only".to_owned(),
        "--wait".to_owned(),
        "--follow".to_owned(),
    ];
    if let Some(pid) = watch_pid {
        args.push("--watch-pid".to_owned());
        args.push(pid.to_string());
    }
    args
}

/// Builds the tmux `display-popup` arguments for `agent-manager tmux-popup`.
///
/// When `borderless` is `true`, passes `-B` (tmux 3.3+) so `agent-manager`'s own
/// rounded outline (`╭─ <session> ─╮`) acts as the single crisp popup border.
#[allow(clippy::too_many_arguments)]
pub fn build_display_popup_args(
    width: &str,
    height: &str,
    client: Option<&str>,
    cwd: &Path,
    borderless: bool,
    env: &ForwardedEnv,
    monitor_bin: &Path,
    monitor_args: &[String],
) -> Vec<String> {
    let mut args = vec!["display-popup".to_owned(), "-E".to_owned()];
    if borderless {
        args.push("-B".to_owned());
    }
    if let Some(c) = client.filter(|s| !s.trim().is_empty()) {
        args.push("-c".to_owned());
        args.push(c.to_owned());
    }
    args.push("-w".to_owned());
    args.push(width.to_owned());
    args.push("-h".to_owned());
    args.push(height.to_owned());
    args.push("-d".to_owned());
    args.push(cwd.to_string_lossy().into_owned());
    env.push_tmux_flags(&mut args);
    args.push("--".to_owned());
    args.extend(build_env_exec_argv(monitor_bin, monitor_args));
    args
}

/// Builds a direct-exec command vector prefixed with `/usr/bin/env` so tmux 3.5
/// always receives >= 2 arguments and invokes `execvp` directly (never `/bin/sh -c`).
pub fn build_env_exec_argv(bin: &Path, extra_args: &[String]) -> Vec<String> {
    build_env_exec_argv_with_unsets(bin, extra_args, &[])
}

/// Builds a direct-exec command vector prefixed with `/usr/bin/env` and optional
/// `-u KEY` flags to strip stale tmux server variables absent from the caller's
/// environment before `execvp`ing `bin`.
pub fn build_env_exec_argv_with_unsets(
    bin: &Path,
    extra_args: &[String],
    unset_vars: &[String],
) -> Vec<String> {
    let bin_str = bin.to_string_lossy().into_owned();
    let needs_sep = !unset_vars.is_empty() && (bin_str.starts_with('-') || bin_str.contains('='));
    let mut argv =
        Vec::with_capacity(2 + unset_vars.len() * 2 + usize::from(needs_sep) + extra_args.len());
    argv.push("/usr/bin/env".to_owned());
    for key in unset_vars {
        argv.push("-u".to_owned());
        argv.push(key.clone());
    }
    if needs_sep {
        argv.push("--".to_owned());
    }
    argv.push(bin_str);
    argv.extend(extra_args.iter().cloned());
    argv
}

/// Builds the tmux `new-session` arguments (for launching outside `$TMUX`).
#[allow(clippy::too_many_arguments)]
pub fn build_new_session_args(
    session_name: &str,
    window_name: &str,
    cwd: &Path,
    size: (u16, u16),
    env: &ForwardedEnv,
    env_sync: &AgentEnvSync,
    extra_agent_env: &[(String, String)],
    agent_bin: &Path,
    agent_args: &[String],
) -> Vec<String> {
    let (cols, rows) = size;
    let mut args = vec![
        "new-session".to_owned(),
        "-d".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{session_id} #{window_id} #{pane_id} #{pane_pid}".to_owned(),
        "-s".to_owned(),
        session_name.to_owned(),
        "-n".to_owned(),
        window_name.to_owned(),
        "-c".to_owned(),
        cwd.to_string_lossy().into_owned(),
        "-x".to_owned(),
        cols.to_string(),
        "-y".to_owned(),
        rows.to_string(),
    ];
    env.push_tmux_flags(&mut args);
    let (sync_sets, sync_unsets) = env_sync.budgeted_pane_overrides(env, MAX_TMUX_CREATE_ENV_BYTES);
    for (key, val) in sync_sets {
        args.push("-e".to_owned());
        args.push(format!("{key}={val}"));
    }
    for (key, val) in extra_agent_env {
        args.push("-e".to_owned());
        args.push(format!("{key}={val}"));
    }
    args.push("--".to_owned());
    args.extend(build_env_exec_argv_with_unsets(
        agent_bin,
        agent_args,
        &sync_unsets,
    ));
    args
}

/// Builds a strictly session-scoped tmux `set-option -t <session_id> <option> <value>` command.
///
/// Never passes `-g` or `-s` so global and other-session options remain untouched.
pub fn build_session_option_args(session_id: &str, option: &str, value: &str) -> Vec<String> {
    vec![
        "set-option".to_owned(),
        "-t".to_owned(),
        session_id.to_owned(),
        option.to_owned(),
        value.to_owned(),
    ]
}

/// Builds the tmux `set-option` arguments to show or hide the status bar for a single session.
///
/// Uses session-scoped `-t <session_id>` with no `-g` or `-s` flag so global and
/// server options remain untouched.
pub fn build_set_status_args(session_id: &str, enabled: bool) -> Vec<String> {
    build_session_option_args(session_id, "status", if enabled { "on" } else { "off" })
}

/// Builds the tmux `set-option` arguments to hide the status bar for a single session.
pub fn build_hide_status_args(session_id: &str) -> Vec<String> {
    build_set_status_args(session_id, false)
}

/// Builds the `#(...)` tmux status-right widget fragment invoking `agent-manager tmux-status`.
pub fn build_status_widget(monitor_bin: &Path) -> String {
    let bin = sh_double_quote_token(&monitor_bin.to_string_lossy());
    format!(" #({bin} tmux-status --pane \"#{{pane_id}}\" --project \"#{{pane_current_path}}\") ")
}

/// Wraps `build_status_widget` in an isolated high-contrast dark pill for embedding into
/// an existing tmux session's `status-right` (e.g. Dracula / powerline themes).
pub fn build_embedded_status_widget(monitor_bin: &Path) -> String {
    let widget = build_status_widget(monitor_bin);
    format!("#[fg=colour252,bg=colour235]{widget}#[default]")
}

/// Prepends `widget` to an existing tmux `status-right` value if `tmux-status` is not already present.
///
/// Prepending keeps the widget out of trailing powerline pills (such as Dracula's date/clock block)
/// and returns `None` when `current` already contains `tmux-status` so repeated launches stay idempotent.
pub fn merge_status_right(current: &str, widget: &str) -> Option<String> {
    if current.contains("tmux-status") {
        return None;
    }
    if current.trim().is_empty() {
        return Some(widget.to_owned());
    }
    if current.starts_with(' ') || widget.ends_with(' ') {
        Some(format!("{widget}{current}"))
    } else {
        Some(format!("{widget} {current}"))
    }
}

/// Formats a tmux `prefix` option value (e.g. `C-b`, `C-a`) into a compact cheat-sheet token (`^b`, `^a`).
pub fn format_tmux_prefix_hint(prefix: &str) -> String {
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        return "^b".to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix("C-") {
        if !rest.is_empty() {
            return format!("^{rest}");
        }
    }
    trimmed.to_owned()
}

fn escape_tmux_format_text(text: &str) -> String {
    text.replace('#', "##")
}

const fn agent_badge_bg(agent: LaunchAgent) -> &'static str {
    match agent {
        LaunchAgent::Antigravity => "colour75",
        LaunchAgent::Claude => "colour176",
        LaunchAgent::OpenCode => "colour114",
        LaunchAgent::Codex => "colour81",
    }
}

/// Builds the left project badge for a dedicated standalone `agent-manager launch` status bar.
///
/// Highlights in warm yellow while tmux `client_prefix` is active for clear shortcut feedback.
pub fn build_dedicated_status_left(opts: &LaunchOptions) -> String {
    let raw_project = opts
        .current_dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent-manager");
    let project = escape_tmux_format_text(raw_project);
    let accent = agent_badge_bg(opts.agent);
    format!(
        "#[fg=colour235,bg={accent},bold]#{{?client_prefix,#[bg=colour221],}} ◆ {project} #[fg=colour252,bg=colour235,nobold] "
    )
}

/// Builds the subtle right-side shortcut cheat-sheet reflecting only enabled launch keybindings.
pub fn build_shortcut_hints(opts: &LaunchOptions, prefix_hint: &str) -> String {
    let prefix = escape_tmux_format_text(prefix_hint);
    let mut items: Vec<String> = Vec::with_capacity(3);
    if !opts.no_toggle_key {
        let key = escape_tmux_format_text(effective_toggle_key(opts));
        items.push(format!(
            "#[fg=colour248]{prefix} {key}#[fg=colour244] split"
        ));
    }
    if !opts.no_popup_key {
        let key = escape_tmux_format_text(effective_popup_key(opts));
        items.push(format!(
            "#[fg=colour248]{prefix} {key}#[fg=colour244] popup"
        ));
    }
    if !opts.no_status_key {
        let key = escape_tmux_format_text(effective_status_key(opts));
        items.push(format!("#[fg=colour248]{prefix} {key}#[fg=colour244] bar"));
    }
    if items.is_empty() {
        return String::new();
    }
    format!("#[fg=colour240]│ {} ", items.join("#[fg=colour240] · "))
}

/// Builds `status-right` for a dedicated standalone `agent-manager launch` session:
/// the live Fluxo B widget followed by subtle shortcut hints.
pub fn build_dedicated_status_right(
    monitor_bin: &Path,
    opts: &LaunchOptions,
    prefix_hint: &str,
) -> String {
    let widget = build_status_widget(monitor_bin);
    let hints = build_shortcut_hints(opts, prefix_hint);
    if hints.is_empty() {
        widget
    } else {
        format!("{widget}{hints}")
    }
}

/// Builds the full set of session-scoped `set-option` commands for a dedicated standalone
/// `agent-manager launch` status bar (overrides global themes like Dracula for this session only).
pub fn build_dedicated_status_bar_commands(
    session_id: &str,
    monitor_bin: &Path,
    opts: &LaunchOptions,
    prefix_hint: &str,
) -> Vec<Vec<String>> {
    let status_left = build_dedicated_status_left(opts);
    let status_right = build_dedicated_status_right(monitor_bin, opts, prefix_hint);
    vec![
        build_set_status_args(session_id, opts.tmux_status),
        build_status_interval_args(session_id, DEFAULT_STATUS_INTERVAL_SECS),
        build_session_option_args(session_id, "status-style", DEDICATED_STATUS_STYLE),
        build_session_option_args(
            session_id,
            "status-left-length",
            &DEDICATED_STATUS_LEFT_LENGTH.to_string(),
        ),
        build_session_option_args(session_id, "status-left", &status_left),
        build_session_option_args(session_id, "window-status-separator", ""),
        build_session_option_args(
            session_id,
            "window-status-current-format",
            DEDICATED_WINDOW_STATUS_CURRENT_FORMAT,
        ),
        build_session_option_args(
            session_id,
            "window-status-format",
            DEDICATED_WINDOW_STATUS_FORMAT,
        ),
        build_status_right_length_args(session_id, MIN_STATUS_RIGHT_LENGTH),
        build_status_right_args(session_id, &status_right),
    ]
}

/// Builds the session-scoped tmux `set-option` arguments for `status-interval`.
pub fn build_status_interval_args(session_id: &str, seconds: u16) -> Vec<String> {
    build_session_option_args(session_id, "status-interval", &seconds.to_string())
}

/// Builds the session-scoped tmux `set-option` arguments for `status-right`.
pub fn build_status_right_args(session_id: &str, value: &str) -> Vec<String> {
    build_session_option_args(session_id, "status-right", value)
}

/// Builds the session-scoped tmux `set-option` arguments for `status-right-length`.
pub fn build_status_right_length_args(session_id: &str, length: u16) -> Vec<String> {
    build_session_option_args(session_id, "status-right-length", &length.to_string())
}

/// Builds the tmux `new-window` arguments (when `-w` / `--new-window` is passed inside `$TMUX`).
#[allow(clippy::too_many_arguments)]
pub fn build_new_window_args(
    window_name: &str,
    cwd: &Path,
    env: &ForwardedEnv,
    env_sync: &AgentEnvSync,
    extra_agent_env: &[(String, String)],
    agent_bin: &Path,
    agent_args: &[String],
) -> Vec<String> {
    let mut args = vec![
        "new-window".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{window_id} #{pane_id} #{pane_pid}".to_owned(),
        "-n".to_owned(),
        window_name.to_owned(),
        "-c".to_owned(),
        cwd.to_string_lossy().into_owned(),
    ];
    env.push_tmux_flags(&mut args);
    let (sync_sets, sync_unsets) = env_sync.budgeted_pane_overrides(env, MAX_TMUX_CREATE_ENV_BYTES);
    for (key, val) in sync_sets {
        args.push("-e".to_owned());
        args.push(format!("{key}={val}"));
    }
    for (key, val) in extra_agent_env {
        args.push("-e".to_owned());
        args.push(format!("{key}={val}"));
    }
    args.push("--".to_owned());
    args.extend(build_env_exec_argv_with_unsets(
        agent_bin,
        agent_args,
        &sync_unsets,
    ));
    args
}

/// Builds the tmux `split-window` arguments for the footer monitor pane.
pub fn build_split_footer_args(
    target_pane: &str,
    height: u16,
    cwd: &Path,
    env: &ForwardedEnv,
    monitor_bin: &Path,
    monitor_args: &[String],
) -> Vec<String> {
    let mut args = vec![
        "split-window".to_owned(),
        "-d".to_owned(),
        "-v".to_owned(),
        "-l".to_owned(),
        height.to_string(),
        "-t".to_owned(),
        target_pane.to_owned(),
        "-c".to_owned(),
        cwd.to_string_lossy().into_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{pane_id}".to_owned(),
    ];
    env.push_tmux_flags(&mut args);
    args.push("--".to_owned());
    args.extend(build_env_exec_argv(monitor_bin, monitor_args));
    args
}

/// Builds the guarded static `window-resized` hook command used when auto-resize is disabled.
pub fn fixed_height_resize_hook(footer_pane: &str, height: u16) -> String {
    format!(
        "if-shell -F '#{{&&:#{{!=:#{{window_zoomed_flag}},1}},#{{==:#{{window_panes}},2}}}}' 'resize-pane -t {footer_pane} -y {height}'"
    )
}

/// Escapes a token for `/bin/sh` using double quotes only when needed so it can
/// be safely embedded inside a tmux `run-shell -b` command string.
fn sh_double_quote_token(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':' | b'=' | b'%')
        })
    {
        s.to_owned()
    } else {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            if matches!(ch, '\\' | '"' | '$' | '`') {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    }
}

/// Returns the effective tmux prefix key used to toggle the footer split.
pub fn effective_toggle_key(opts: &LaunchOptions) -> &str {
    opts.toggle_key.as_deref().unwrap_or(DEFAULT_TOGGLE_KEY)
}

/// Builds the tmux `bind-key` arguments to register the runtime footer toggle shortcut.
pub fn build_toggle_bind_args(key: &str, monitor_bin: &Path) -> Vec<String> {
    let bin = sh_double_quote_token(&monitor_bin.to_string_lossy());
    let shell_cmd = format!("{bin} tmux-toggle \"#{{pane_id}}\"");
    vec![
        "bind-key".to_owned(),
        "-T".to_owned(),
        "prefix".to_owned(),
        key.to_owned(),
        "run-shell".to_owned(),
        "-b".to_owned(),
        shell_cmd,
    ]
}

/// Decides whether the default toggle key may be bound without clobbering a user's binding.
///
/// Binds only when `tmux list-keys -T prefix <key>` exited non-zero (unbound) or its output
/// already points to `tmux-toggle`.
pub fn should_bind_default_key(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok || list_keys_stdout.contains("tmux-toggle")
}

/// Returns the effective tmux prefix key used to open the floating agent-flow popup.
pub fn effective_popup_key(opts: &LaunchOptions) -> &str {
    opts.popup_key.as_deref().unwrap_or(DEFAULT_POPUP_KEY)
}

/// Builds the tmux `bind-key` arguments to register the floating popup shortcut.
pub fn build_popup_bind_args(key: &str, monitor_bin: &Path) -> Vec<String> {
    let bin = sh_double_quote_token(&monitor_bin.to_string_lossy());
    let shell_cmd = format!("{bin} tmux-popup -c \"#{{client_name}}\" \"#{{pane_id}}\"");
    vec![
        "bind-key".to_owned(),
        "-T".to_owned(),
        "prefix".to_owned(),
        key.to_owned(),
        "run-shell".to_owned(),
        "-b".to_owned(),
        shell_cmd,
    ]
}

/// Decides whether the default popup key may be bound without clobbering a user's binding.
///
/// Binds only when `tmux list-keys -T prefix <key>` exited non-zero (unbound) or its output
/// already points to `tmux-popup`.
pub fn should_bind_default_popup_key(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok || list_keys_stdout.contains("tmux-popup")
}

/// Returns the effective tmux prefix key used to toggle the tmux status bar.
pub fn effective_status_key(opts: &LaunchOptions) -> &str {
    opts.status_key.as_deref().unwrap_or(DEFAULT_STATUS_KEY)
}

/// Builds the tmux `bind-key` arguments to toggle the current session's tmux status bar on/off.
///
/// Uses session-scoped `set-option status on|off` (no `-g`) via `if-shell -F` so toggling
/// requires no subprocess and never mutates other tmux sessions.
pub fn build_status_bind_args(key: &str) -> Vec<String> {
    vec![
        "bind-key".to_owned(),
        "-T".to_owned(),
        "prefix".to_owned(),
        key.to_owned(),
        "if-shell".to_owned(),
        "-F".to_owned(),
        "#{==:#{status},off}".to_owned(),
        "set-option status on".to_owned(),
        "set-option status off".to_owned(),
    ]
}

/// Returns tmux `extended-keys` (`modifyOtherKeys` / `csi-u`) shift key aliases for a single
/// uppercase ASCII letter (e.g. `"A"` -> `["S-a", "S-A"]`).
///
/// When terminals with `extkeys` enabled (such as Ghostty, Kitty, or WezTerm with tmux
/// `extended-keys on`) send `Shift+a` after the prefix, tmux 3.5 parses `CSI 27;2;65~` as `S-A`
/// and `CSI 97;2u` as `S-a` instead of plain `A`. Binding these aliases (guarded so existing user
/// bindings are never clobbered) ensures `prefix + A` works consistently across all terminals.
pub fn extended_shift_key_aliases(key: &str) -> Vec<String> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_uppercase() => {
            vec![format!("S-{}", ch.to_ascii_lowercase()), format!("S-{ch}")]
        }
        _ => Vec::new(),
    }
}

/// Decides whether the default status-bar toggle key may be bound without clobbering a user's binding.
///
/// Binds only when `tmux list-keys -T prefix <key>` exited non-zero (unbound) or its output
/// already points to our status toggle command.
pub fn should_bind_default_status_key(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok || list_keys_stdout.contains("set-option status on")
}

/// Sanitizes a tmux session or window name component (keeps ASCII alphanumeric, `-`, `_`).
pub fn sanitize_tmux_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "session".to_owned()
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn default_session_name(opts: &LaunchOptions, suffix: &str) -> String {
    if let Some(custom) = &opts.session_name {
        return custom.clone();
    }
    let dir_name = opts
        .current_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_tmux_name)
        .unwrap_or_else(|| "work".to_owned());
    format!("am-{}-{dir_name}-{suffix}", opts.agent.display_name())
}

fn default_window_name(opts: &LaunchOptions) -> String {
    opts.session_name
        .clone()
        .unwrap_or_else(|| opts.agent.display_name().to_owned())
}

/// Resolves an executable `name` using the provided `PATH` value.
pub fn resolve_in_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return is_executable(candidate).then(|| candidate.to_path_buf());
    }
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        let full = dir.join(name);
        if is_executable(&full) {
            return Some(full);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn run_tmux_raw_output(tmux_bin: &Path, args: &[String]) -> Result<String, String> {
    let output = Command::new(tmux_bin)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run tmux: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(format!(
            "tmux {} failed: {detail}",
            args.first().map(String::as_str).unwrap_or("")
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

fn run_tmux_output(tmux_bin: &Path, args: &[String]) -> Result<String, String> {
    run_tmux_raw_output(tmux_bin, args).map(|s| s.trim().to_owned())
}

fn run_tmux_quiet(tmux_bin: &Path, args: &[&str]) {
    let _ = Command::new(tmux_bin).args(args).output();
}

fn format_shell_preview(bin: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(shell_escape(&bin.to_string_lossy()));
    for a in args {
        parts.push(shell_escape(a));
    }
    parts.join(" ")
}

/// Formats a tmux command preview for `--dry-run`, redacting values of sensitive
/// `-e KEY=VAL` entries so secrets never leak to stdout.
pub fn format_redacted_tmux_preview(bin: &Path, args: &[String]) -> String {
    let mut redacted = Vec::with_capacity(args.len());
    let mut prev_was_env_flag = false;
    let mut past_separator = false;
    for arg in args {
        if !past_separator && arg == "--" {
            past_separator = true;
            prev_was_env_flag = false;
            redacted.push(arg.clone());
            continue;
        }
        if prev_was_env_flag {
            prev_was_env_flag = false;
            if let Some((key, _val)) = arg.split_once('=') {
                if is_sensitive_env_key(key) {
                    redacted.push(format!("{key}=<redacted>"));
                    continue;
                }
            }
            redacted.push(arg.clone());
            continue;
        }
        if !past_separator && arg == "-e" {
            prev_was_env_flag = true;
        }
        redacted.push(arg.clone());
    }
    format_shell_preview(bin, &redacted)
}

fn query_effective_tmux_env(
    tmux_bin: &Path,
    inside_tmux: bool,
) -> Option<BTreeMap<String, String>> {
    let raw_global =
        run_tmux_raw_output(tmux_bin, &["show-environment".to_owned(), "-g".to_owned()]).ok()?;
    let global = parse_tmux_show_environment(&raw_global);
    if global.is_empty() {
        return None;
    }
    let session = if inside_tmux {
        run_tmux_raw_output(tmux_bin, &["show-environment".to_owned()])
            .ok()
            .map(|raw| parse_tmux_show_environment(&raw))
    } else {
        None
    };
    Some(resolve_effective_tmux_env(&global, session.as_ref()))
}

fn apply_session_env_sync(tmux_bin: &Path, session_id: &str, sync: &AgentEnvSync) {
    for cmd in build_session_env_commands(session_id, sync) {
        run_tmux_vec_quiet(tmux_bin, &cmd);
    }
}

fn shell_escape(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':' | b'=' | b'%')
        })
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Executes `agent-manager launch`.
pub fn run(opts: &LaunchOptions) -> Result<u8, String> {
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref()).ok_or_else(|| {
        "tmux not found in PATH; install tmux (e.g. `brew install tmux`) to use `agent-manager launch`"
            .to_owned()
    })?;
    let agent_name = opts.agent.binary_name();
    let agent_bin = resolve_in_path(agent_name, path_env.as_deref()).ok_or_else(|| {
        format!(
            "'{agent_name}' not found in PATH; install it or ensure it is on PATH before launching"
        )
    })?;
    let monitor_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-manager"));
    let env = ForwardedEnv::from_current_env();

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let xdg_config_path = xdg_config_home
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    let cfg = config_from_environment(xdg_config_home.as_deref(), home.as_deref());
    let already_installed = memory::is_agent_memory_installed(
        to_install_agent(opts.agent),
        home.as_deref(),
        xdg_config_path.as_deref(),
    );
    let memory_enabled = opts
        .memory
        .unwrap_or(cfg.memory.enabled_by_default || already_installed);
    let vault_dir = opts.vault.clone().or(cfg.memory.vault_dir);

    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    let claude_root = home.as_ref().map(|h| h.join(".claude"));
    let agy_root = home
        .as_ref()
        .map(|h| h.join(".gemini").join("antigravity-cli"));
    let opencode_root = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
    let codex_root = default_codex_root(home.as_deref(), codex_home.as_deref());

    let mut snapshot_ids = snapshot_session_ids_sources(
        claude_root.as_deref(),
        agy_root.as_deref(),
        opencode_root.as_deref(),
        codex_root.as_deref(),
        opts.agent.source_choice(),
        &opts.current_dir,
    );
    // Prioritize session IDs already claimed by other live tmux panes so they are
    // never dropped by `MAX_EXCLUDE_SESSIONS` or missed by unindexed 1-turn history.
    let sibling_claims = query_sibling_pane_claims(None, &opts.current_dir);
    if !sibling_claims.claimed_sessions.is_empty() {
        let mut merged: Vec<String> = sibling_claims.claimed_sessions.into_iter().collect();
        merged.sort();
        for id in snapshot_ids {
            if !merged.contains(&id) {
                merged.push(id);
            }
        }
        snapshot_ids = merged;
    }
    let now_ms = now_epoch_ms();
    let uuid = generate_uuid_v4()
        .map_err(|e| format!("failed to generate session UUID from /dev/urandom: {e}"))?;
    let short_id = uuid.get(..8).unwrap_or("launch").to_owned();
    let mut plan = plan_correlation(opts.agent, &opts.agent_args, now_ms, &snapshot_ids, || {
        uuid.clone()
    });

    let existing_opencode_env = std::env::var("OPENCODE_CONFIG_CONTENT").ok();
    let memory_injection = apply_memory_launch_injection(
        opts.agent,
        &plan.agent_args,
        memory_enabled,
        already_installed,
        &monitor_bin,
        &opts.current_dir,
        vault_dir.as_deref(),
        existing_opencode_env.as_deref(),
    );
    let effective_memory_enabled = matches!(
        memory_injection.mode,
        MemoryInjectionMode::InstalledGlobal | MemoryInjectionMode::Ephemeral
    );
    if !opts.dry_run && memory_injection.mode == MemoryInjectionMode::MissingGlobalInstall {
        eprintln!(
            "warning: Antigravity memory MCP is not installed; run `agent-manager install memory --agent agy` to configure it"
        );
    }
    plan.agent_args = memory_injection.agent_args;
    let extra_agent_env = memory_injection.extra_agent_env;

    let inside_tmux = std::env::var("TMUX")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let needs_tmux_env_sync = !inside_tmux || opts.new_window;
    let env_sync = if needs_tmux_env_sync {
        let caller_env: BTreeMap<String, String> = std::env::vars().collect();
        let tmux_env = query_effective_tmux_env(&tmux_bin, inside_tmux);
        AgentEnvSync::compute(&caller_env, tmux_env.as_ref(), &extra_agent_env)
    } else {
        AgentEnvSync::default()
    };
    let (term_cols, term_rows) = crossterm::terminal::size().unwrap_or((120, 40));

    if opts.dry_run {
        let initial_height = compute_initial_height(opts, term_rows);
        let session_name = default_session_name(opts, &short_id);
        let window_name = default_window_name(opts);
        let monitor_args = build_monitor_args(opts, &plan.binding, None, Some("<agent_pane>"));
        let mode = if !inside_tmux {
            "outside-tmux (new-session + attach)"
        } else if opts.new_window {
            "inside-tmux (new-window)"
        } else {
            "inside-tmux (in-place split + exec)"
        };
        println!("mode: {mode}");
        println!("agent: {}", agent_bin.display());
        println!("monitor: {}", monitor_bin.display());
        println!("cwd: {}", opts.current_dir.display());
        let vault_display = vault_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| memory::default_vault_dir().display().to_string());
        match memory_injection.mode {
            MemoryInjectionMode::InstalledGlobal => {
                println!("memory: enabled (installed globally, vault={vault_display})");
            }
            MemoryInjectionMode::Ephemeral => {
                println!("memory: enabled (ephemeral, vault={vault_display})");
            }
            MemoryInjectionMode::MissingGlobalInstall => {
                println!(
                    "memory: not installed for agy (run `agent-manager install memory --agent agy`)"
                );
            }
            MemoryInjectionMode::Disabled => {
                println!("memory: disabled");
            }
        }
        for (key, val) in &extra_agent_env {
            println!("agent_env: {key}={val}");
        }
        println!(
            "initial_height: {initial_height} (auto_resize={})",
            opts.auto_resize
        );
        println!("binding: {:?}", plan.binding);
        if !env_sync.is_empty() {
            let set_keys: Vec<&str> = env_sync.set_vars.iter().map(|(k, _)| k.as_str()).collect();
            println!(
                "env_sync: set=[{}] unset=[{}]",
                set_keys.join(", "),
                env_sync.unset_vars.join(", ")
            );
        }
        if !inside_tmux {
            let create = build_new_session_args(
                &session_name,
                &window_name,
                &opts.current_dir,
                (term_cols, term_rows),
                &env,
                &env_sync,
                &extra_agent_env,
                &agent_bin,
                &plan.agent_args,
            );
            println!(
                "tmux create: {}",
                format_redacted_tmux_preview(&tmux_bin, &create)
            );
        } else if opts.new_window {
            let create = build_new_window_args(
                &window_name,
                &opts.current_dir,
                &env,
                &env_sync,
                &extra_agent_env,
                &agent_bin,
                &plan.agent_args,
            );
            println!(
                "tmux create: {}",
                format_redacted_tmux_preview(&tmux_bin, &create)
            );
        } else {
            println!(
                "agent exec: {}",
                format_shell_preview(&agent_bin, &plan.agent_args)
            );
        }
        if opts.tmux_status {
            let set_status = build_set_status_args("<session_id>", true);
            println!(
                "tmux status: {}",
                format_shell_preview(&tmux_bin, &set_status)
            );
            let interval = build_status_interval_args("<session_id>", DEFAULT_STATUS_INTERVAL_SECS);
            if !inside_tmux {
                let status_left = build_session_option_args(
                    "<session_id>",
                    "status-left",
                    &build_dedicated_status_left(opts),
                );
                let right_val = build_dedicated_status_right(&monitor_bin, opts, "^b");
                let status_right = build_status_right_args("<session_id>", &right_val);
                println!(
                    "tmux status widget: {} && {} && {}",
                    format_shell_preview(&tmux_bin, &interval),
                    format_shell_preview(&tmux_bin, &status_left),
                    format_shell_preview(&tmux_bin, &status_right)
                );
            } else {
                let widget = build_embedded_status_widget(&monitor_bin);
                let status_right = build_status_right_args("<session_id>", &widget);
                println!(
                    "tmux status widget: {} && {}",
                    format_shell_preview(&tmux_bin, &interval),
                    format_shell_preview(&tmux_bin, &status_right)
                );
            }
        } else if !inside_tmux {
            let hide_status = build_hide_status_args("<session_id>");
            println!(
                "tmux status: {}",
                format_shell_preview(&tmux_bin, &hide_status)
            );
        }
        let split = build_split_footer_args(
            "<agent_pane>",
            initial_height,
            &opts.current_dir,
            &env,
            &monitor_bin,
            &monitor_args,
        );
        println!("tmux footer: {}", format_shell_preview(&tmux_bin, &split));
        if opts.no_toggle_key {
            println!("toggle_key: disabled");
        } else {
            let key = effective_toggle_key(opts);
            let bind = build_toggle_bind_args(key, &monitor_bin);
            println!(
                "toggle_key: prefix + {key} ({})",
                format_shell_preview(&tmux_bin, &bind)
            );
        }
        if opts.no_popup_key {
            println!("popup_key: disabled");
        } else {
            let key = effective_popup_key(opts);
            let bind = build_popup_bind_args(key, &monitor_bin);
            println!(
                "popup_key: prefix + {key} ({})",
                format_shell_preview(&tmux_bin, &bind)
            );
        }
        if opts.no_status_key {
            println!("status_key: disabled");
        } else {
            let key = effective_status_key(opts);
            let bind = build_status_bind_args(key);
            println!(
                "status_key: prefix + {key} ({})",
                format_shell_preview(&tmux_bin, &bind)
            );
        }
        return Ok(0);
    }

    let ctx = LaunchContext {
        tmux_bin: &tmux_bin,
        agent_bin: &agent_bin,
        monitor_bin: &monitor_bin,
        opts,
        plan: &plan,
        env: &env,
        env_sync: &env_sync,
        extra_agent_env: &extra_agent_env,
        memory_enabled: effective_memory_enabled,
        vault_dir: vault_dir.as_deref(),
    };

    if inside_tmux && opts.new_window {
        return run_new_window(&ctx, term_rows);
    }

    if inside_tmux {
        return run_in_place(&ctx, term_rows);
    }

    run_new_session(&ctx, &short_id, (term_cols, term_rows))
}

struct LaunchContext<'a> {
    tmux_bin: &'a Path,
    agent_bin: &'a Path,
    monitor_bin: &'a Path,
    opts: &'a LaunchOptions,
    plan: &'a CorrelationPlan,
    env: &'a ForwardedEnv,
    env_sync: &'a AgentEnvSync,
    extra_agent_env: &'a [(String, String)],
    memory_enabled: bool,
    vault_dir: Option<&'a Path>,
}

struct PaneToggleMetadata<'a> {
    agent_pane: &'a str,
    footer_pane: &'a str,
    height: u16,
    cwd: &'a Path,
    monitor_args: &'a [String],
    watch_pid: Option<u32>,
    session_id: Option<&'a str>,
    memory_enabled: Option<bool>,
    vault_dir: Option<&'a Path>,
}

fn store_pane_toggle_metadata(tmux_bin: &Path, meta: &PaneToggleMetadata<'_>) {
    let height_str = meta.height.to_string();
    let cwd_str = meta.cwd.to_string_lossy();
    let argv_json = serde_json::to_string(meta.monitor_args).unwrap_or_else(|_| "[]".to_owned());

    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            meta.agent_pane,
            OPT_AGENT_PANE,
            meta.agent_pane,
        ],
    );
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            meta.agent_pane,
            OPT_FOOTER_PANE,
            meta.footer_pane,
        ],
    );
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            meta.agent_pane,
            OPT_HEIGHT,
            &height_str,
        ],
    );
    run_tmux_quiet(
        tmux_bin,
        &["set-option", "-p", "-t", meta.agent_pane, OPT_CWD, &cwd_str],
    );
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            meta.agent_pane,
            OPT_MONITOR_ARGV,
            &argv_json,
        ],
    );
    if let Some(pid) = meta.watch_pid {
        let pid_str = pid.to_string();
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-option",
                "-p",
                "-t",
                meta.agent_pane,
                OPT_WATCH_PID,
                &pid_str,
            ],
        );
    } else {
        run_tmux_quiet(
            tmux_bin,
            &["set-option", "-pu", "-t", meta.agent_pane, OPT_WATCH_PID],
        );
    }
    if let Some(session_id) = meta.session_id.filter(|s| !s.is_empty()) {
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-option",
                "-p",
                "-t",
                meta.agent_pane,
                OPT_SESSION_ID,
                session_id,
            ],
        );
    } else {
        run_tmux_quiet(
            tmux_bin,
            &["set-option", "-pu", "-t", meta.agent_pane, OPT_SESSION_ID],
        );
    }
    if let Some(enabled) = meta.memory_enabled {
        let val = if enabled { "on" } else { "off" };
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-option",
                "-p",
                "-t",
                meta.agent_pane,
                OPT_MEMORY_ENABLED,
                val,
            ],
        );
    } else {
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-option",
                "-pu",
                "-t",
                meta.agent_pane,
                OPT_MEMORY_ENABLED,
            ],
        );
    }
    if let Some(vault_dir) = meta.vault_dir {
        let vault_str = vault_dir.to_string_lossy();
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-option",
                "-p",
                "-t",
                meta.agent_pane,
                OPT_VAULT_DIR,
                &vault_str,
            ],
        );
    } else {
        run_tmux_quiet(
            tmux_bin,
            &["set-option", "-pu", "-t", meta.agent_pane, OPT_VAULT_DIR],
        );
    }

    // Back-pointer on footer_pane so toggling while focused on the footer closes it cleanly.
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            meta.footer_pane,
            OPT_AGENT_PANE,
            meta.agent_pane,
        ],
    );
}

fn clear_pane_toggle_metadata(tmux_bin: &Path, pane_id: &str) {
    for opt in [
        OPT_AGENT_PANE,
        OPT_FOOTER_PANE,
        OPT_HEIGHT,
        OPT_CWD,
        OPT_MONITOR_ARGV,
        OPT_WATCH_PID,
        OPT_SESSION_ID,
        OPT_MEMORY_ENABLED,
        OPT_VAULT_DIR,
    ] {
        run_tmux_quiet(tmux_bin, &["set-option", "-pu", "-t", pane_id, opt]);
    }
}

fn install_guarded_prefix_key<F, G>(
    tmux_bin: &Path,
    key: &str,
    check_guard: bool,
    guard: &F,
    build_args: &G,
) where
    F: Fn(bool, &str) -> bool,
    G: Fn(&str) -> Vec<String>,
{
    if check_guard {
        let Ok(output) = Command::new(tmux_bin)
            .args(["list-keys", "-T", "prefix", key])
            .output()
        else {
            return;
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !guard(output.status.success(), &stdout) {
            return;
        }
    }
    let bind_args = build_args(key);
    run_tmux_vec_quiet(tmux_bin, &bind_args);
}

fn install_prefix_key_with_shift_aliases<F, G>(
    tmux_bin: &Path,
    key: &str,
    is_default: bool,
    guard: F,
    build_args: G,
) where
    F: Fn(bool, &str) -> bool,
    G: Fn(&str) -> Vec<String>,
{
    install_guarded_prefix_key(tmux_bin, key, is_default, &guard, &build_args);
    for alias in extended_shift_key_aliases(key) {
        install_guarded_prefix_key(tmux_bin, &alias, true, &guard, &build_args);
    }
}

fn install_toggle_keybinding(tmux_bin: &Path, monitor_bin: &Path, opts: &LaunchOptions) {
    if opts.no_toggle_key {
        return;
    }
    let key = effective_toggle_key(opts);
    install_prefix_key_with_shift_aliases(
        tmux_bin,
        key,
        opts.toggle_key.is_none(),
        should_bind_default_key,
        |k| build_toggle_bind_args(k, monitor_bin),
    );
}

fn install_popup_keybinding(tmux_bin: &Path, monitor_bin: &Path, opts: &LaunchOptions) {
    if opts.no_popup_key {
        return;
    }
    let key = effective_popup_key(opts);
    install_prefix_key_with_shift_aliases(
        tmux_bin,
        key,
        opts.popup_key.is_none(),
        should_bind_default_popup_key,
        |k| build_popup_bind_args(k, monitor_bin),
    );
}

fn install_status_keybinding(tmux_bin: &Path, opts: &LaunchOptions) {
    if opts.no_status_key {
        return;
    }
    let key = effective_status_key(opts);
    install_prefix_key_with_shift_aliases(
        tmux_bin,
        key,
        opts.status_key.is_none(),
        should_bind_default_status_key,
        build_status_bind_args,
    );
}

fn query_session_option(tmux_bin: &Path, session_id: &str, option: &str) -> Option<String> {
    run_tmux_raw_output(
        tmux_bin,
        &[
            "show-options".to_owned(),
            "-v".to_owned(),
            "-t".to_owned(),
            session_id.to_owned(),
            option.to_owned(),
        ],
    )
    .ok()
    .filter(|s| !s.is_empty())
    .or_else(|| {
        run_tmux_raw_output(
            tmux_bin,
            &[
                "show-options".to_owned(),
                "-gv".to_owned(),
                option.to_owned(),
            ],
        )
        .ok()
    })
}

fn query_pane_session_id(tmux_bin: &Path, pane_id: &str) -> Option<String> {
    run_tmux_output(
        tmux_bin,
        &[
            "display-message".to_owned(),
            "-p".to_owned(),
            "-t".to_owned(),
            pane_id.to_owned(),
            "#{session_id}".to_owned(),
        ],
    )
    .ok()
    .filter(|s| !s.is_empty())
}

fn run_tmux_vec_quiet(tmux_bin: &Path, args: &[String]) {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_tmux_quiet(tmux_bin, &refs);
}

/// Configures the tmux status bar on `session_id` (strictly session-scoped, never `-g`).
///
/// - **Standalone sessions** (`standalone == true`): applies a dedicated, clean dark status bar
///   with the project badge on the left, Fluxo B live widget + subtle shortcut hints on the right,
///   and minimal window tabs (shown only when >1 window exists), overriding global themes such as
///   Dracula for this session only. When `--no-tmux-status` is passed, sets `status off` while still
///   applying the dedicated layout so toggling on with `prefix + b` reveals it immediately.
/// - **Existing tmux sessions** (`standalone == false`): when enabled (default), preserves the
///   user's existing status bar and prepends the Fluxo B widget inside its own high-contrast dark
///   segment before `status-right` (idempotently) with `status-right-length >= 160`. When
///   `--no-tmux-status` is passed, leaves the existing session status bar untouched.
fn configure_session_status_bar(
    tmux_bin: &Path,
    session_id: &str,
    monitor_bin: &Path,
    opts: &LaunchOptions,
    standalone: bool,
) {
    if standalone {
        let prefix_raw = query_session_option(tmux_bin, session_id, "prefix").unwrap_or_default();
        let prefix_hint = format_tmux_prefix_hint(&prefix_raw);
        for cmd in build_dedicated_status_bar_commands(session_id, monitor_bin, opts, &prefix_hint)
        {
            run_tmux_vec_quiet(tmux_bin, &cmd);
        }
        return;
    }

    if !opts.tmux_status {
        return;
    }
    let status_args = build_set_status_args(session_id, true);
    run_tmux_vec_quiet(tmux_bin, &status_args);

    let interval_args = build_status_interval_args(session_id, DEFAULT_STATUS_INTERVAL_SECS);
    run_tmux_vec_quiet(tmux_bin, &interval_args);

    let current_right =
        query_session_option(tmux_bin, session_id, "status-right").unwrap_or_default();
    let widget = build_embedded_status_widget(monitor_bin);
    if let Some(merged) = merge_status_right(&current_right, &widget) {
        let right_args = build_status_right_args(session_id, &merged);
        run_tmux_vec_quiet(tmux_bin, &right_args);
    }

    let current_len = query_session_option(tmux_bin, session_id, "status-right-length")
        .and_then(|s| s.trim().parse::<u16>().ok());
    if current_len.is_none_or(|n| n < MIN_STATUS_RIGHT_LENGTH) {
        let len_args = build_status_right_length_args(session_id, MIN_STATUS_RIGHT_LENGTH);
        run_tmux_vec_quiet(tmux_bin, &len_args);
    }
}

fn wire_footer_and_hooks(
    ctx: &LaunchContext<'_>,
    window_id: &str,
    agent_pane: &str,
    agent_pid: Option<u32>,
    initial_height: u16,
) -> Result<String, String> {
    let tmux_bin = ctx.tmux_bin;
    let opts = ctx.opts;
    // Temporarily prevent fast-exiting agent from destroying the pane mid-setup.
    run_tmux_quiet(
        tmux_bin,
        &["set-option", "-p", "-t", agent_pane, "remain-on-exit", "on"],
    );

    let monitor_args = build_monitor_args(opts, &ctx.plan.binding, agent_pid, Some(agent_pane));
    let split_args = build_split_footer_args(
        agent_pane,
        initial_height,
        &opts.current_dir,
        ctx.env,
        ctx.monitor_bin,
        &monitor_args,
    );
    let footer_pane = run_tmux_output(tmux_bin, &split_args)?;

    // Check whether the agent already died during setup.
    let dead_check = run_tmux_output(
        tmux_bin,
        &[
            "display-message".to_owned(),
            "-p".to_owned(),
            "-t".to_owned(),
            agent_pane.to_owned(),
            "#{pane_dead}".to_owned(),
        ],
    )
    .unwrap_or_default();
    if dead_check == "1" {
        let captured = run_tmux_output(
            tmux_bin,
            &[
                "capture-pane".to_owned(),
                "-p".to_owned(),
                "-t".to_owned(),
                agent_pane.to_owned(),
            ],
        )
        .unwrap_or_default();
        run_tmux_quiet(tmux_bin, &["kill-pane", "-t", &footer_pane]);
        run_tmux_quiet(tmux_bin, &["kill-pane", "-t", agent_pane]);
        let snippet = captured.trim();
        return Err(if snippet.is_empty() {
            format!(
                "{} exited immediately after launch",
                opts.agent.display_name()
            )
        } else {
            format!(
                "{} exited immediately after launch:\n{snippet}",
                opts.agent.display_name()
            )
        });
    }

    // Explicitly turn remain-on-exit off on both panes (overrides any global ~/.tmux.conf setting).
    // Agent exit teardown relies strictly on `--watch-pid` (never tmux `pane-exited` hooks,
    // which tmux 3.5 dispatches on the newly focused pane when unrelated panes/windows close).
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            agent_pane,
            "remain-on-exit",
            "off",
        ],
    );
    run_tmux_quiet(
        tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            &footer_pane,
            "remain-on-exit",
            "off",
        ],
    );

    // Static window-resized hook ONLY when dynamic auto-resize is disabled (dedicated 2-pane
    // window in `new-session` / `new-window`; `resize-pane -t <dead_pane>` is a harmless no-op
    // after the footer exits, so no `pane-exited` cleanup hook is installed).
    if !opts.auto_resize {
        let resize_hook = fixed_height_resize_hook(&footer_pane, initial_height);
        run_tmux_quiet(
            tmux_bin,
            &[
                "set-hook",
                "-w",
                "-t",
                window_id,
                "window-resized",
                &resize_hook,
            ],
        );
    }

    let explicit_session_id = match &ctx.plan.binding {
        SessionBinding::ExplicitSession(id) => Some(id.as_str()),
        _ => None,
    };
    store_pane_toggle_metadata(
        tmux_bin,
        &PaneToggleMetadata {
            agent_pane,
            footer_pane: &footer_pane,
            height: initial_height,
            cwd: &opts.current_dir,
            monitor_args: &monitor_args,
            watch_pid: agent_pid,
            session_id: explicit_session_id,
            memory_enabled: Some(ctx.memory_enabled),
            vault_dir: ctx.vault_dir,
        },
    );
    install_toggle_keybinding(tmux_bin, ctx.monitor_bin, opts);
    install_popup_keybinding(tmux_bin, ctx.monitor_bin, opts);
    install_status_keybinding(tmux_bin, opts);

    // Defensively keep focus on the top agent pane.
    run_tmux_quiet(tmux_bin, &["select-pane", "-t", agent_pane]);
    Ok(footer_pane)
}

fn run_new_session(
    ctx: &LaunchContext<'_>,
    short_id: &str,
    size: (u16, u16),
) -> Result<u8, String> {
    let session_name = default_session_name(ctx.opts, short_id);
    let window_name = default_window_name(ctx.opts);
    let create_args = build_new_session_args(
        &session_name,
        &window_name,
        &ctx.opts.current_dir,
        size,
        ctx.env,
        ctx.env_sync,
        ctx.extra_agent_env,
        ctx.agent_bin,
        &ctx.plan.agent_args,
    );
    let created = run_tmux_output(ctx.tmux_bin, &create_args)?;
    let mut parts = created.split_whitespace();
    let (Some(session_id), Some(window_id), Some(agent_pane)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("unexpected tmux new-session output: {created:?}"));
    };
    let agent_pid = parts.next().and_then(|s| s.parse::<u32>().ok());
    // Sync caller profile env into the newly created standalone session (`-t <session_id>`, never `-g`)
    // so additional panes/windows opened later inside this session inherit the same profile.
    apply_session_env_sync(ctx.tmux_bin, session_id, ctx.env_sync);
    // Configure the tmux status bar on the new standalone session before splitting the footer
    // (active by default with the live `tmux-status` widget; `--no-tmux-status` starts hidden).
    configure_session_status_bar(ctx.tmux_bin, session_id, ctx.monitor_bin, ctx.opts, true);
    let available_rows = size.1.saturating_sub(u16::from(ctx.opts.tmux_status));
    let initial_height = compute_initial_height(ctx.opts, available_rows);

    if let Err(err) = wire_footer_and_hooks(ctx, window_id, agent_pane, agent_pid, initial_height) {
        run_tmux_quiet(ctx.tmux_bin, &["kill-session", "-t", session_id]);
        return Err(err);
    }

    let err = Command::new(ctx.tmux_bin)
        .args(["attach-session", "-t", session_id])
        .exec();
    Err(format!("failed to exec tmux attach-session: {err}"))
}

fn run_new_window(ctx: &LaunchContext<'_>, fallback_rows: u16) -> Result<u8, String> {
    let win_rows = run_tmux_output(
        ctx.tmux_bin,
        &[
            "display-message".to_owned(),
            "-p".to_owned(),
            "#{window_height}".to_owned(),
        ],
    )
    .ok()
    .and_then(|s| s.parse::<u16>().ok())
    .unwrap_or(fallback_rows);

    let window_name = default_window_name(ctx.opts);
    let create_args = build_new_window_args(
        &window_name,
        &ctx.opts.current_dir,
        ctx.env,
        ctx.env_sync,
        ctx.extra_agent_env,
        ctx.agent_bin,
        &ctx.plan.agent_args,
    );
    let created = run_tmux_output(ctx.tmux_bin, &create_args)?;
    let mut parts = created.split_whitespace();
    let (Some(window_id), Some(agent_pane)) = (parts.next(), parts.next()) else {
        return Err(format!("unexpected tmux new-window output: {created:?}"));
    };
    let agent_pid = parts.next().and_then(|s| s.parse::<u32>().ok());
    if let Some(session_id) = query_pane_session_id(ctx.tmux_bin, agent_pane) {
        configure_session_status_bar(ctx.tmux_bin, &session_id, ctx.monitor_bin, ctx.opts, false);
    }
    let initial_height = compute_initial_height(ctx.opts, win_rows);

    if let Err(err) = wire_footer_and_hooks(ctx, window_id, agent_pane, agent_pid, initial_height) {
        run_tmux_quiet(ctx.tmux_bin, &["kill-window", "-t", window_id]);
        return Err(err);
    }

    Ok(0)
}

fn parse_pane_target_geometry(geom: &str, fallback_rows: u16) -> Option<(String, String, u16)> {
    let mut parts = geom.split_whitespace();
    let pane_id = parts.next().filter(|s| !s.is_empty())?.to_owned();
    let window_id = parts.next().unwrap_or_default().to_owned();
    let pane_rows = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(fallback_rows);
    Some((pane_id, window_id, pane_rows))
}

fn resolve_current_pane_geometry(
    tmux_bin: &Path,
    env_tmux_pane: Option<&str>,
    fallback_rows: u16,
) -> Result<(String, String, u16), String> {
    let fmt = "#{pane_id} #{window_id} #{pane_height}";
    let candidate = env_tmux_pane.map(str::trim).filter(|s| !s.is_empty());
    let validated = candidate.and_then(|pane| {
        run_tmux_output(
            tmux_bin,
            &[
                "display-message".to_owned(),
                "-p".to_owned(),
                "-t".to_owned(),
                pane.to_owned(),
                fmt.to_owned(),
            ],
        )
        .ok()
        .and_then(|raw| parse_pane_target_geometry(&raw, fallback_rows))
    });
    if let Some(geom) = validated {
        return Ok(geom);
    }
    let raw = run_tmux_output(
        tmux_bin,
        &[
            "display-message".to_owned(),
            "-p".to_owned(),
            fmt.to_owned(),
        ],
    )?;
    parse_pane_target_geometry(&raw, fallback_rows)
        .ok_or_else(|| format!("unexpected tmux display-message output: {raw:?}"))
}

fn run_in_place(ctx: &LaunchContext<'_>, fallback_rows: u16) -> Result<u8, String> {
    let env_pane = std::env::var("TMUX_PANE").ok();
    let (current_pane, _window_id, pane_rows) =
        resolve_current_pane_geometry(ctx.tmux_bin, env_pane.as_deref(), fallback_rows)?;

    let initial_height = compute_initial_height(ctx.opts, pane_rows);
    // `exec` below keeps the same PID for the agent process, so `--watch-pid`
    // cleanly closes the footer when the agent finishes and returns to the shell.
    let our_pid = std::process::id();
    let monitor_args = build_monitor_args(
        ctx.opts,
        &ctx.plan.binding,
        Some(our_pid),
        Some(&current_pane),
    );
    let split_args = build_split_footer_args(
        &current_pane,
        initial_height,
        &ctx.opts.current_dir,
        ctx.env,
        ctx.monitor_bin,
        &monitor_args,
    );
    let footer_pane = run_tmux_output(ctx.tmux_bin, &split_args)?;
    run_tmux_quiet(
        ctx.tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            &footer_pane,
            "remain-on-exit",
            "off",
        ],
    );
    let explicit_session_id = match &ctx.plan.binding {
        SessionBinding::ExplicitSession(id) => Some(id.as_str()),
        _ => None,
    };
    store_pane_toggle_metadata(
        ctx.tmux_bin,
        &PaneToggleMetadata {
            agent_pane: &current_pane,
            footer_pane: &footer_pane,
            height: initial_height,
            cwd: &ctx.opts.current_dir,
            monitor_args: &monitor_args,
            watch_pid: Some(our_pid),
            session_id: explicit_session_id,
            memory_enabled: Some(ctx.memory_enabled),
            vault_dir: ctx.vault_dir,
        },
    );
    if let Some(session_id) = query_pane_session_id(ctx.tmux_bin, &current_pane) {
        configure_session_status_bar(ctx.tmux_bin, &session_id, ctx.monitor_bin, ctx.opts, false);
    }
    install_toggle_keybinding(ctx.tmux_bin, ctx.monitor_bin, ctx.opts);
    install_popup_keybinding(ctx.tmux_bin, ctx.monitor_bin, ctx.opts);
    install_status_keybinding(ctx.tmux_bin, ctx.opts);
    run_tmux_quiet(ctx.tmux_bin, &["select-pane", "-t", &current_pane]);

    let mut agent_cmd = Command::new(ctx.agent_bin);
    agent_cmd.args(&ctx.plan.agent_args);
    for (key, val) in ctx.extra_agent_env {
        agent_cmd.env(key, val);
    }
    let err = agent_cmd.exec();
    run_tmux_quiet(ctx.tmux_bin, &["kill-pane", "-t", &footer_pane]);
    clear_pane_toggle_metadata(ctx.tmux_bin, &current_pane);
    Err(format!("failed to exec {}: {err}", ctx.agent_bin.display()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TogglePaneState {
    pane_id: String,
    window_id: String,
    pane_height: u16,
    pane_pid: Option<u32>,
    agent_pane: Option<String>,
    footer_pane: Option<String>,
    stored_height: Option<u16>,
    watch_pid: Option<u32>,
}

fn parse_toggle_pane_state(raw: &str) -> Option<TogglePaneState> {
    let mut parts = raw.split('|');
    let pane_id = parts.next()?.trim();
    if pane_id.is_empty() {
        return None;
    }
    let window_id = parts.next()?.trim();
    let pane_height = parts.next()?.trim().parse::<u16>().ok()?;
    let pane_pid = parts.next()?.trim().parse::<u32>().ok();
    let non_empty = |s: &str| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    let agent_pane = non_empty(parts.next()?);
    let footer_pane = non_empty(parts.next()?);
    let stored_height = parts.next()?.trim().parse::<u16>().ok();
    let watch_pid = parts.next()?.trim().parse::<u32>().ok();
    Some(TogglePaneState {
        pane_id: pane_id.to_owned(),
        window_id: window_id.to_owned(),
        pane_height,
        pane_pid,
        agent_pane,
        footer_pane,
        stored_height,
        watch_pid,
    })
}

fn pane_exists_in_list(list_panes_stdout: &str, target_pane: &str) -> bool {
    list_panes_stdout
        .lines()
        .any(|line| line.trim() == target_pane)
}

fn query_toggle_pane_state(
    tmux_bin: &Path,
    pane_id: Option<&str>,
) -> Result<TogglePaneState, String> {
    let fmt = "#{pane_id}|#{window_id}|#{pane_height}|#{pane_pid}|#{@am_agent_pane}|#{@am_footer_pane}|#{@am_height}|#{@am_watch_pid}";
    let explicit = pane_id.map(str::trim).filter(|s| !s.is_empty());
    let env_pane = std::env::var("TMUX_PANE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let raw = if let Some(p) = explicit {
        run_tmux_output(
            tmux_bin,
            &[
                "display-message".to_owned(),
                "-p".to_owned(),
                "-t".to_owned(),
                p.to_owned(),
                fmt.to_owned(),
            ],
        )?
    } else if let Some(p) = env_pane {
        run_tmux_output(
            tmux_bin,
            &[
                "display-message".to_owned(),
                "-p".to_owned(),
                "-t".to_owned(),
                p,
                fmt.to_owned(),
            ],
        )
        .or_else(|_| {
            run_tmux_output(
                tmux_bin,
                &[
                    "display-message".to_owned(),
                    "-p".to_owned(),
                    fmt.to_owned(),
                ],
            )
        })?
    } else {
        run_tmux_output(
            tmux_bin,
            &[
                "display-message".to_owned(),
                "-p".to_owned(),
                fmt.to_owned(),
            ],
        )?
    };
    parse_toggle_pane_state(&raw).ok_or_else(|| format!("unexpected tmux pane metadata: {raw:?}"))
}

fn query_pane_format(tmux_bin: &Path, pane_id: &str, format: &str) -> Option<String> {
    run_tmux_raw_output(
        tmux_bin,
        &[
            "display-message".to_owned(),
            "-p".to_owned(),
            "-t".to_owned(),
            pane_id.to_owned(),
            format.to_owned(),
        ],
    )
    .ok()
    .filter(|s| !s.is_empty())
}

/// Toggles the `agent-manager` tmux footer split for `pane_id` (or the active pane).
///
/// Handles three cases:
/// 1. Focused on a `footer_pane` (`@am_agent_pane != pane_id`): closes the footer and focuses its agent pane.
/// 2. Focused on a launched `agent_pane` (`@am_agent_pane == pane_id`): closes the footer if alive,
///    otherwise respawns it with the stored `@am_monitor_argv` while `@am_watch_pid` is alive.
/// 3. Ordinary pane (or stale `@am_watch_pid` already exited): spawns an ad-hoc footer right below
///    `pane_id` watching its current working directory and records `@am_*` options for clean toggling.
pub fn run_tmux_toggle(pane_id: Option<&str>) -> Result<u8, String> {
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref()).ok_or_else(|| {
        "tmux not found in PATH; `agent-manager tmux-toggle` requires tmux".to_owned()
    })?;
    let monitor_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-manager"));
    let env = ForwardedEnv::from_current_env();

    let state = query_toggle_pane_state(&tmux_bin, pane_id)?;

    // Case 1: Focused on a footer pane (`@am_agent_pane` points to a different pane).
    if let Some(ref agent_pane) = state.agent_pane {
        if agent_pane != &state.pane_id {
            run_tmux_quiet(
                &tmux_bin,
                &["set-option", "-pu", "-t", agent_pane, OPT_FOOTER_PANE],
            );
            run_tmux_quiet(&tmux_bin, &["select-pane", "-t", agent_pane]);
            run_tmux_quiet(&tmux_bin, &["kill-pane", "-t", &state.pane_id]);
            return Ok(0);
        }
    }

    // Case 2: Focused on an agent pane with `@am_agent_pane == pane_id`.
    if state.agent_pane.as_deref() == Some(state.pane_id.as_str()) {
        if let Some(ref footer_pane) = state.footer_pane {
            let panes = run_tmux_output(
                &tmux_bin,
                &[
                    "list-panes".to_owned(),
                    "-t".to_owned(),
                    state.window_id.clone(),
                    "-F".to_owned(),
                    "#{pane_id}".to_owned(),
                ],
            )
            .unwrap_or_default();
            if pane_exists_in_list(&panes, footer_pane) {
                run_tmux_quiet(&tmux_bin, &["kill-pane", "-t", footer_pane]);
                run_tmux_quiet(
                    &tmux_bin,
                    &["set-option", "-pu", "-t", &state.pane_id, OPT_FOOTER_PANE],
                );
                return Ok(0);
            }
        }

        // Footer is currently closed: check `@am_watch_pid` before respawning.
        let watched_alive = state.watch_pid.is_none_or(is_pid_alive);
        if watched_alive {
            if let Some(argv_json) =
                query_pane_format(&tmux_bin, &state.pane_id, "#{@am_monitor_argv}")
            {
                if let Ok(monitor_args) = serde_json::from_str::<Vec<String>>(&argv_json) {
                    if !monitor_args.is_empty() {
                        let cwd = query_pane_format(&tmux_bin, &state.pane_id, "#{@am_cwd}")
                            .or_else(|| {
                                query_pane_format(&tmux_bin, &state.pane_id, "#{pane_current_path}")
                            })
                            .map(PathBuf::from)
                            .unwrap_or_else(|| {
                                std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
                            });
                        let target_height =
                            state.stored_height.unwrap_or(DEFAULT_LOGS_FOOTER_HEIGHT);
                        let height = clamp_footer_height(target_height, state.pane_height);
                        let split_args = build_split_footer_args(
                            &state.pane_id,
                            height,
                            &cwd,
                            &env,
                            &monitor_bin,
                            &monitor_args,
                        );
                        let new_footer = run_tmux_output(&tmux_bin, &split_args)?;
                        run_tmux_quiet(
                            &tmux_bin,
                            &[
                                "set-option",
                                "-p",
                                "-t",
                                &new_footer,
                                "remain-on-exit",
                                "off",
                            ],
                        );
                        run_tmux_quiet(
                            &tmux_bin,
                            &[
                                "set-option",
                                "-p",
                                "-t",
                                &state.pane_id,
                                OPT_FOOTER_PANE,
                                &new_footer,
                            ],
                        );
                        run_tmux_quiet(
                            &tmux_bin,
                            &[
                                "set-option",
                                "-p",
                                "-t",
                                &new_footer,
                                OPT_AGENT_PANE,
                                &state.pane_id,
                            ],
                        );
                        run_tmux_quiet(&tmux_bin, &["select-pane", "-t", &state.pane_id]);
                        return Ok(0);
                    }
                }
            }
        }

        // Stale metadata (watched process exited or invalid saved argv): clear and fall through.
        clear_pane_toggle_metadata(&tmux_bin, &state.pane_id);
    }

    // Case 3: Ordinary pane — spawn an ad-hoc footer right below `pane_id`.
    let cwd = query_pane_format(&tmux_bin, &state.pane_id, "#{pane_current_path}")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    let monitor_args = build_adhoc_monitor_args(&cwd, &state.pane_id, state.pane_pid);
    let height = clamp_footer_height(DEFAULT_LOGS_FOOTER_HEIGHT, state.pane_height);
    let split_args = build_split_footer_args(
        &state.pane_id,
        height,
        &cwd,
        &env,
        &monitor_bin,
        &monitor_args,
    );
    let new_footer = run_tmux_output(&tmux_bin, &split_args)?;
    run_tmux_quiet(
        &tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            &new_footer,
            "remain-on-exit",
            "off",
        ],
    );
    store_pane_toggle_metadata(
        &tmux_bin,
        &PaneToggleMetadata {
            agent_pane: &state.pane_id,
            footer_pane: &new_footer,
            height,
            cwd: &cwd,
            monitor_args: &monitor_args,
            watch_pid: state.pane_pid,
            session_id: None,
            memory_enabled: None,
            vault_dir: None,
        },
    );
    run_tmux_quiet(&tmux_bin, &["select-pane", "-t", &state.pane_id]);
    Ok(0)
}

/// Opens a floating tmux popup running `agent-manager` in `--boxes-only` mode
/// (agent flow only; pressing `b` inside toggles logs, `q`/`Esc` closes cleanly).
pub fn run_tmux_popup(opts: &TmuxPopupOptions) -> Result<u8, String> {
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref()).ok_or_else(|| {
        "tmux not found in PATH; `agent-manager tmux-popup` requires tmux".to_owned()
    })?;
    let monitor_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-manager"));
    let env = ForwardedEnv::from_current_env();

    let state = query_toggle_pane_state(&tmux_bin, opts.pane_id.as_deref())?;

    // If invoked from a footer pane, target its paired agent pane instead.
    let target_state = if let Some(ref agent_pane) = state.agent_pane {
        if agent_pane != &state.pane_id {
            query_toggle_pane_state(&tmux_bin, Some(agent_pane)).unwrap_or(state)
        } else {
            state
        }
    } else {
        state
    };

    let (cwd, monitor_args) = resolve_popup_launch_args(&tmux_bin, &target_state);
    let client = opts.client.as_deref();

    let args_borderless = build_display_popup_args(
        &opts.width,
        &opts.height,
        client,
        &cwd,
        true,
        &env,
        &monitor_bin,
        &monitor_args,
    );
    match run_tmux_output(&tmux_bin, &args_borderless) {
        Ok(_) => Ok(0),
        Err(first_err) => {
            // Older tmux (< 3.3) does not accept `-B`; retry with default popup border.
            if first_err.contains("unknown flag") || first_err.contains("usage:") {
                let args_bordered = build_display_popup_args(
                    &opts.width,
                    &opts.height,
                    client,
                    &cwd,
                    false,
                    &env,
                    &monitor_bin,
                    &monitor_args,
                );
                run_tmux_output(&tmux_bin, &args_bordered)?;
                Ok(0)
            } else {
                Err(first_err)
            }
        }
    }
}

fn resolve_popup_launch_args(tmux_bin: &Path, state: &TogglePaneState) -> (PathBuf, Vec<String>) {
    let watched_alive = state.watch_pid.is_none_or(is_pid_alive);
    if state.agent_pane.as_deref() == Some(state.pane_id.as_str()) && watched_alive {
        if let Some(argv_json) = query_pane_format(tmux_bin, &state.pane_id, "#{@am_monitor_argv}")
        {
            if let Ok(saved_args) = serde_json::from_str::<Vec<String>>(&argv_json) {
                if !saved_args.is_empty() {
                    let cwd = query_pane_format(tmux_bin, &state.pane_id, "#{@am_cwd}")
                        .or_else(|| {
                            query_pane_format(tmux_bin, &state.pane_id, "#{pane_current_path}")
                        })
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
                        });
                    return (cwd, adapt_monitor_args_for_popup(&saved_args));
                }
            }
        }
    }

    let cwd = query_pane_format(tmux_bin, &state.pane_id, "#{pane_current_path}")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    let args = build_adhoc_popup_monitor_args(&cwd, state.pane_pid);
    (cwd, args)
}

/// Pane metadata resolved for `agent-manager tmux-status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneStatusContext {
    pub cwd: Option<PathBuf>,
    pub monitor_argv: Option<Vec<String>>,
    pub session_id: Option<String>,
    pub memory_enabled: Option<bool>,
    pub vault_dir: Option<PathBuf>,
}

pub(crate) fn parse_pane_memory_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Some(true),
        "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Session ownership information gathered from sibling `agent-manager` tmux panes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiblingPaneClaims {
    /// Session IDs already claimed by other live agent panes.
    pub claimed_sessions: HashSet<String>,
    /// True when another live agent pane in the same workspace is still waiting
    /// (`--wait-new` without an attached `@am_session_id`) for its own brand-new session.
    pub has_waiting_sibling_in_project: bool,
}

fn normalize_path_key(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() && path.trim().starts_with('/') {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn workspace_keys_for_path(path: &Path) -> Vec<String> {
    let raw = normalize_path_key(&path.to_string_lossy());
    let mut keys = vec![raw.clone()];
    if let Ok(canon) = std::fs::canonicalize(path) {
        let c = normalize_path_key(&canon.to_string_lossy());
        if c != raw {
            keys.push(c);
        }
    }
    keys
}

fn extract_argv_session_and_wait_new(argv: &[String]) -> (Option<String>, bool) {
    let mut session = None;
    let mut wait_new = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--session" => {
                if let Some(val) = argv.get(i + 1) {
                    if !val.is_empty() {
                        session = Some(val.clone());
                    }
                    i += 2;
                    continue;
                }
            }
            "--wait-new" => wait_new = true,
            _ => {}
        }
        i += 1;
    }
    (session, wait_new)
}

/// Rewrites a saved footer `@am_monitor_argv` so it is pinned to `--session <session_id> --wait`,
/// stripping any `--wait-new`, `--after`, `--exclude-session`, or previous `--session` flags.
pub fn pin_monitor_argv_to_session(argv: &[String], session_id: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len() + 3);
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--wait-new" | "--wait" => {
                i += 1;
            }
            "--after" | "--exclude-session" | "--session" => {
                i += 2;
            }
            _ => {
                out.push(argv[i].clone());
                i += 1;
            }
        }
    }
    out.push("--session".to_owned());
    out.push(session_id.to_owned());
    out.push("--wait".to_owned());
    out
}

/// Pins `agent_pane` in tmux to `session_id` by updating `@am_session_id` and rewriting
/// `@am_monitor_argv` to `--session <session_id> --wait`. Best-effort no-op outside tmux.
pub fn pin_pane_session_id(agent_pane: &str, session_id: &str) {
    let agent_pane = agent_pane.trim();
    let session_id = session_id.trim();
    if agent_pane.is_empty() || session_id.is_empty() {
        return;
    }
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let Some(tmux_bin) = resolve_in_path("tmux", path_env.as_deref()) else {
        return;
    };
    run_tmux_quiet(
        &tmux_bin,
        &[
            "set-option",
            "-p",
            "-t",
            agent_pane,
            OPT_SESSION_ID,
            session_id,
        ],
    );
    if let Some(argv_json) = query_pane_format(&tmux_bin, agent_pane, "#{@am_monitor_argv}") {
        if let Ok(saved) = serde_json::from_str::<Vec<String>>(&argv_json) {
            if !saved.is_empty() {
                let pinned = pin_monitor_argv_to_session(&saved, session_id);
                if let Ok(updated_json) = serde_json::to_string(&pinned) {
                    run_tmux_quiet(
                        &tmux_bin,
                        &[
                            "set-option",
                            "-p",
                            "-t",
                            agent_pane,
                            OPT_MONITOR_ARGV,
                            &updated_json,
                        ],
                    );
                }
            }
        }
    }
}

/// Parses `tmux list-panes -a` tab-separated lines
/// (`pane_id \t @am_agent_pane \t @am_session_id \t @am_cwd \t @am_monitor_argv`)
/// into [`SiblingPaneClaims`], excluding `my_agent_pane`.
pub fn parse_sibling_pane_claims(
    raw: &str,
    my_agent_pane: Option<&str>,
    project_dir: &Path,
) -> SiblingPaneClaims {
    let mut claims = SiblingPaneClaims::default();
    let my_pane = my_agent_pane.map(str::trim).filter(|s| !s.is_empty());
    let target_keys = workspace_keys_for_path(project_dir);

    for line in raw.lines() {
        let mut fields = line.splitn(5, '\t');
        let Some(pane_id) = fields.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(agent_pane) = fields.next().map(str::trim) else {
            continue;
        };
        let Some(session_opt) = fields.next().map(str::trim) else {
            continue;
        };
        let Some(cwd_opt) = fields.next().map(str::trim) else {
            continue;
        };
        let argv_opt = fields.next().map(str::trim).unwrap_or("");

        // Only consider launched agent panes (ignore ordinary panes and footer back-pointers).
        if agent_pane != pane_id {
            continue;
        }
        if my_pane == Some(pane_id) {
            continue;
        }

        let parsed_argv = if argv_opt.is_empty() {
            Vec::new()
        } else {
            serde_json::from_str::<Vec<String>>(argv_opt).unwrap_or_default()
        };
        let (argv_session, argv_wait_new) = extract_argv_session_and_wait_new(&parsed_argv);

        let effective_session = if !session_opt.is_empty() {
            Some(session_opt.to_owned())
        } else {
            argv_session
        };

        if let Some(sid) = effective_session {
            claims.claimed_sessions.insert(sid);
        } else if argv_wait_new && !cwd_opt.is_empty() {
            let cwd_keys = workspace_keys_for_path(Path::new(cwd_opt));
            if cwd_keys.iter().any(|k| target_keys.iter().any(|t| t == k)) {
                claims.has_waiting_sibling_in_project = true;
            }
        }
    }

    claims
}

/// Queries all live tmux panes for sessions already claimed or awaited by sibling
/// `agent-manager` panes. Returns empty claims outside tmux or when `tmux` is unavailable.
pub fn query_sibling_pane_claims(
    my_agent_pane: Option<&str>,
    project_dir: &Path,
) -> SiblingPaneClaims {
    let has_tmux_env = std::env::var("TMUX")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    if !has_tmux_env && my_agent_pane.is_none() {
        return SiblingPaneClaims::default();
    }
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let Some(tmux_bin) = resolve_in_path("tmux", path_env.as_deref()) else {
        return SiblingPaneClaims::default();
    };
    let fmt = "#{pane_id}\t#{@am_agent_pane}\t#{@am_session_id}\t#{@am_cwd}\t#{@am_monitor_argv}";
    let Ok(raw) = run_tmux_output(
        &tmux_bin,
        &[
            "list-panes".to_owned(),
            "-a".to_owned(),
            "-F".to_owned(),
            fmt.to_owned(),
        ],
    ) else {
        return SiblingPaneClaims::default();
    };
    parse_sibling_pane_claims(&raw, my_agent_pane, project_dir)
}

/// Queries a tmux pane's working directory and (if launched & still alive) its saved
/// `@am_monitor_argv` and `@am_session_id` so `tmux-status` can attach to the exact
/// session bound to that pane.
pub(crate) fn query_pane_status_context(pane_id: &str) -> Option<PaneStatusContext> {
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref())?;
    let state = query_toggle_pane_state(&tmux_bin, Some(pane_id)).ok()?;
    let target_state = if let Some(ref agent_pane) = state.agent_pane {
        if agent_pane != &state.pane_id {
            query_toggle_pane_state(&tmux_bin, Some(agent_pane)).unwrap_or(state)
        } else {
            state
        }
    } else {
        state
    };

    let watched_alive = target_state.watch_pid.is_none_or(is_pid_alive);
    let is_live_launched =
        target_state.agent_pane.as_deref() == Some(target_state.pane_id.as_str()) && watched_alive;
    let monitor_argv = if is_live_launched {
        query_pane_format(&tmux_bin, &target_state.pane_id, "#{@am_monitor_argv}")
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .filter(|v| !v.is_empty())
    } else {
        None
    };
    let session_id = if is_live_launched {
        query_pane_format(&tmux_bin, &target_state.pane_id, "#{@am_session_id}")
    } else {
        None
    };
    let memory_enabled = if is_live_launched {
        query_pane_format(&tmux_bin, &target_state.pane_id, "#{@am_memory}")
            .as_deref()
            .and_then(parse_pane_memory_flag)
    } else {
        None
    };
    let vault_dir = if is_live_launched {
        query_pane_format(&tmux_bin, &target_state.pane_id, "#{@am_vault}").map(PathBuf::from)
    } else {
        None
    };

    let cwd = query_pane_format(&tmux_bin, &target_state.pane_id, "#{@am_cwd}")
        .or_else(|| query_pane_format(&tmux_bin, &target_state.pane_id, "#{pane_current_path}"))
        .map(PathBuf::from);

    Some(PaneStatusContext {
        cwd,
        monitor_argv,
        session_id,
        memory_enabled,
        vault_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_opts(agent: LaunchAgent) -> LaunchOptions {
        LaunchOptions {
            agent,
            agent_args: Vec::new(),
            current_dir: PathBuf::from("/Users/dev/my-project"),
            height: None,
            auto_resize: true,
            no_follow: false,
            boxes_only: false,
            in_place: false,
            new_window: false,
            toggle_key: None,
            no_toggle_key: false,
            popup_key: None,
            no_popup_key: false,
            term_key: None,
            no_term_key: false,
            status_key: None,
            no_status_key: false,
            session_name: None,
            log_lines: 5,
            tmux_status: true,
            memory: None,
            vault: None,
            dry_run: false,
        }
    }

    #[test]
    fn uuid_v4_format_and_validation() {
        let id = format_uuid_v4([0xff; 16]);
        assert!(is_uuid(&id), "invalid uuid: {id}");
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));

        let generated = generate_uuid_v4().unwrap();
        assert!(is_uuid(&generated), "generated invalid uuid: {generated}");
        assert_eq!(&generated[14..15], "4");
        assert!(matches!(&generated[19..20], "8" | "9" | "a" | "b"));

        assert!(!is_uuid("not-a-uuid"));
        assert!(!is_uuid("12345678-1234-1234-1234-12345678901z"));
    }

    #[test]
    fn claude_fresh_launch_injects_uuid_and_binds_explicit_session() {
        let uuid = "11111111-2222-4333-8444-555555555555".to_owned();
        let user_args = vec!["--model".to_owned(), "opus".to_owned()];
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &user_args,
            1_700_000_000_000,
            &["old-1".to_owned()],
            || uuid.clone(),
        );
        assert_eq!(
            plan.agent_args,
            vec!["--session-id", &uuid, "--model", "opus"]
        );
        assert_eq!(plan.binding, SessionBinding::ExplicitSession(uuid));
    }

    #[test]
    fn claude_respects_explicit_session_id_resume_continue_and_fork() {
        let explicit = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_owned();

        // Explicit --session-id: no duplicate injection.
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &["--session-id".to_owned(), explicit.clone()],
            1000,
            &[],
            || panic!("should not generate uuid"),
        );
        assert_eq!(plan.agent_args, vec!["--session-id", &explicit]);
        assert_eq!(
            plan.binding,
            SessionBinding::ExplicitSession(explicit.clone())
        );

        // Explicit --resume <uuid>: binds directly.
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &["--resume".to_owned(), explicit.clone()],
            1000,
            &[],
            || panic!("should not generate uuid"),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::ExplicitSession(explicit.clone())
        );

        // Bare -r picker: waits for updated session >= T0 without excluding existing IDs.
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &["-r".to_owned()],
            1000,
            &["old-1".to_owned()],
            || panic!("should not generate uuid"),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 1000,
                exclude_sessions: Vec::new(),
            }
        );

        // -c / --continue without fork: latest in project.
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &["-c".to_owned()],
            1000,
            &["old-1".to_owned()],
            || panic!("should not generate uuid"),
        );
        assert_eq!(plan.binding, SessionBinding::LatestInProject);

        // --fork-session with -r: creates a new session, excludes existing IDs.
        let plan = plan_correlation(
            LaunchAgent::Claude,
            &["-r".to_owned(), explicit, "--fork-session".to_owned()],
            2000,
            &["old-1".to_owned(), "old-2".to_owned()],
            || panic!("should not generate uuid"),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 2000,
                exclude_sessions: vec!["old-1".to_owned(), "old-2".to_owned()],
            }
        );
    }

    #[test]
    fn agy_and_opencode_correlation_modes() {
        // Fresh agy -> wait-new with pre-launch snapshot.
        let plan = plan_correlation(
            LaunchAgent::Antigravity,
            &["--model".to_owned(), "gemini-4-neon-high".to_owned()],
            3000,
            &["conv-1".to_owned()],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 3000,
                exclude_sessions: vec!["conv-1".to_owned()],
            }
        );

        // agy bare -r / --resume picker -> wait-new without excluding existing IDs.
        let plan = plan_correlation(
            LaunchAgent::Antigravity,
            &["-r".to_owned()],
            3000,
            &["conv-1".to_owned()],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 3000,
                exclude_sessions: Vec::new(),
            }
        );

        let plan = plan_correlation(
            LaunchAgent::Antigravity,
            &[
                "--resume".to_owned(),
                "--model".to_owned(),
                "gemini".to_owned(),
            ],
            3000,
            &["conv-1".to_owned()],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 3000,
                exclude_sessions: Vec::new(),
            }
        );

        // agy --conversation <id> -> explicit session.
        let plan = plan_correlation(
            LaunchAgent::Antigravity,
            &["--conversation=conv-99".to_owned()],
            3000,
            &[],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::ExplicitSession("conv-99".to_owned())
        );

        // opencode -s <id> -> explicit; opencode -s <id> --fork -> wait-new.
        let plan = plan_correlation(
            LaunchAgent::OpenCode,
            &["-s".to_owned(), "ses_abc".to_owned()],
            4000,
            &["ses_abc".to_owned()],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::ExplicitSession("ses_abc".to_owned())
        );

        let plan = plan_correlation(
            LaunchAgent::OpenCode,
            &["-s".to_owned(), "ses_abc".to_owned(), "--fork".to_owned()],
            4000,
            &["ses_abc".to_owned()],
            || unreachable!(),
        );
        assert_eq!(
            plan.binding,
            SessionBinding::WaitNew {
                after_ms: 4000,
                exclude_sessions: vec!["ses_abc".to_owned()],
            }
        );

        // Cap excludes at MAX_EXCLUDE_SESSIONS.
        let many: Vec<String> = (0..120).map(|i| format!("s-{i}")).collect();
        let plan = plan_correlation(
            LaunchAgent::Antigravity,
            &[],
            5000,
            &many,
            || unreachable!(),
        );
        let SessionBinding::WaitNew {
            exclude_sessions, ..
        } = plan.binding
        else {
            panic!("expected wait-new");
        };
        assert_eq!(exclude_sessions.len(), MAX_EXCLUDE_SESSIONS);
    }

    #[test]
    fn initial_height_clamping() {
        let mut opts = base_opts(LaunchAgent::Claude);
        // Normal tall terminal (50 rows): default logs height = 7 + (5 + 1) = 13.
        assert_eq!(compute_initial_height(&opts, 50), 13);
        // Fewer log lines (3 -> no ruler): 7 + 3 = 10; 1 -> floored to 10 (MIN_OUTLINE_HEIGHT).
        opts.log_lines = 3;
        assert_eq!(compute_initial_height(&opts, 50), 10);
        opts.log_lines = 1;
        assert_eq!(compute_initial_height(&opts, 50), 10);
        opts.log_lines = 5;
        // Medium terminal (30 rows): 45% of 30 = 13, max_by_agent = 17 -> 13.
        assert_eq!(compute_initial_height(&opts, 30), 13);
        // Compact 24-row terminal: 45% of 24 = 10, max_by_agent = 11 -> 10.
        assert_eq!(compute_initial_height(&opts, 24), 10);
        // Tiny 16-row terminal: clamped to floor 4.
        assert_eq!(compute_initial_height(&opts, 16), 4);
        // Boxes-only mode defaults to 10.
        opts.boxes_only = true;
        assert_eq!(compute_initial_height(&opts, 50), 10);
        // Explicit --height is respected within safe cap.
        opts.boxes_only = false;
        opts.height = Some(18);
        assert_eq!(compute_initial_height(&opts, 50), 18);
        assert_eq!(compute_initial_height(&opts, 30), 13);
    }

    #[test]
    fn tmux_command_builders_use_env_exec_and_forward_env_safely() {
        let env = ForwardedEnv {
            path: Some("/opt/homebrew/bin:/usr/bin".to_owned()),
            colorterm: Some("truecolor".to_owned()),
            home: Some("/tmp/custom-home".to_owned()),
            xdg_data_home: Some("/tmp/xdg-data".to_owned()),
            xdg_config_home: Some("/tmp/xdg-cfg".to_owned()),
        };
        let args = build_new_session_args(
            "am-claude-proj-1234",
            "claude",
            Path::new("/tmp/proj"),
            (140, 45),
            &env,
            &AgentEnvSync::default(),
            &[],
            Path::new("/opt/bin/claude"),
            &["--session-id".to_owned(), "uuid-1".to_owned()],
        );
        assert!(args.windows(2).any(|w| w == ["-x", "140"]));
        assert!(args.windows(2).any(|w| w == ["-y", "45"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-e", "PATH=/opt/homebrew/bin:/usr/bin"])
        );
        assert!(args.windows(2).any(|w| w == ["-e", "COLORTERM=truecolor"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-e", "HOME=/tmp/custom-home"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-e", "XDG_DATA_HOME=/tmp/xdg-data"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-e", "XDG_CONFIG_HOME=/tmp/xdg-cfg"])
        );
        // Never override TERM, TMUX, or TMUX_PANE.
        assert!(!args.iter().any(|a| a.starts_with("TERM=")));
        assert!(!args.iter().any(|a| a.starts_with("TMUX=")));
        assert!(!args.iter().any(|a| a.starts_with("TMUX_PANE=")));
        // Ends with `-- /usr/bin/env <bin> <args...>` (>= 2 args after `--`).
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &args[sep + 1..],
            &["/usr/bin/env", "/opt/bin/claude", "--session-id", "uuid-1"]
        );

        // Even with zero agent args, `/usr/bin/env <bin>` has 2 args so tmux skips `sh -c`.
        let win = build_new_window_args(
            "agy",
            Path::new("/tmp/proj"),
            &env,
            &AgentEnvSync::default(),
            &[],
            Path::new("/Users/me/.local/bin/agy"),
            &[],
        );
        let sep = win.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &win[sep + 1..],
            &["/usr/bin/env", "/Users/me/.local/bin/agy"]
        );

        // Footer monitor args include --logs, --tmux-auto-resize, --tmux-agent-pane, --watch-pid.
        let mut opts = base_opts(LaunchAgent::Claude);
        let mon = build_monitor_args(
            &opts,
            &SessionBinding::ExplicitSession("uuid-1".to_owned()),
            Some(999),
            Some("%1"),
        );
        assert!(mon.contains(&"--logs".to_owned()));
        assert!(!mon.contains(&"--boxes-only".to_owned()));
        assert!(mon.contains(&"--wait".to_owned()));
        assert!(mon.contains(&"--follow".to_owned()));
        assert!(mon.contains(&"--tmux-auto-resize".to_owned()));
        assert!(mon.windows(2).any(|w| w == ["--tmux-agent-pane", "%1"]));
        assert!(mon.windows(2).any(|w| w == ["--watch-pid", "999"]));

        // `--no-follow` omits `--follow` from the footer monitor args.
        opts.no_follow = true;
        let mon_no_follow = build_monitor_args(
            &opts,
            &SessionBinding::ExplicitSession("uuid-1".to_owned()),
            None,
            None,
        );
        assert!(!mon_no_follow.contains(&"--follow".to_owned()));
        assert!(!mon_no_follow.contains(&"--tmux-agent-pane".to_owned()));
        opts.no_follow = false;

        // `--boxes-only` explicitly passes `--boxes-only` (never `--logs`) to override config.toml.
        opts.boxes_only = true;
        let mon_boxes = build_monitor_args(
            &opts,
            &SessionBinding::ExplicitSession("uuid-1".to_owned()),
            None,
            Some("%1"),
        );
        assert!(mon_boxes.contains(&"--boxes-only".to_owned()));
        assert!(!mon_boxes.contains(&"--logs".to_owned()));

        let split = build_split_footer_args(
            "%1",
            13,
            Path::new("/tmp/proj"),
            &env,
            Path::new("/usr/local/bin/agent-manager"),
            &mon,
        );
        assert!(split.contains(&"-d".to_owned()));
        assert!(split.contains(&"-v".to_owned()));
        assert!(split.windows(2).any(|w| w == ["-l", "13"]));
        assert!(split.windows(2).any(|w| w == ["-t", "%1"]));

        // Toggle keybinding uses resolved binary path (quoting paths with spaces safely).
        let bind = build_toggle_bind_args("a", Path::new("/usr/local/bin/agent-manager"));
        assert_eq!(
            bind,
            vec![
                "bind-key",
                "-T",
                "prefix",
                "a",
                "run-shell",
                "-b",
                "/usr/local/bin/agent-manager tmux-toggle \"#{pane_id}\"",
            ]
        );
        let bind_spaced = build_toggle_bind_args("M-m", Path::new("/opt/my tools/agent-manager"));
        assert_eq!(
            bind_spaced,
            vec![
                "bind-key",
                "-T",
                "prefix",
                "M-m",
                "run-shell",
                "-b",
                "\"/opt/my tools/agent-manager\" tmux-toggle \"#{pane_id}\"",
            ]
        );

        // Session-scoped status bar on/off uses `-t <session_id>` with no `-g` or `-s`.
        let show_status = build_set_status_args("$7", true);
        assert_eq!(show_status, vec!["set-option", "-t", "$7", "status", "on"]);
        assert!(!show_status.contains(&"-g".to_owned()));
        assert!(!show_status.contains(&"-s".to_owned()));

        let hide_status = build_hide_status_args("$7");
        assert_eq!(hide_status, vec!["set-option", "-t", "$7", "status", "off"]);
        assert!(!hide_status.contains(&"-g".to_owned()));
        assert!(!hide_status.contains(&"-s".to_owned()));
    }

    #[test]
    fn status_bar_widget_merge_and_toggle_keybinding_are_idempotent_and_safe() {
        let widget = build_status_widget(Path::new("/usr/local/bin/agent-manager"));
        assert_eq!(
            widget,
            " #(/usr/local/bin/agent-manager tmux-status --pane \"#{pane_id}\" --project \"#{pane_current_path}\") "
        );
        let widget_spaced = build_status_widget(Path::new("/opt/my tools/agent-manager"));
        assert!(
            widget_spaced.contains("\"/opt/my tools/agent-manager\" tmux-status"),
            "{widget_spaced}"
        );

        let embedded = build_embedded_status_widget(Path::new("/usr/local/bin/agent-manager"));
        assert!(
            embedded.starts_with("#[fg=colour252,bg=colour235]"),
            "{embedded}"
        );
        assert!(embedded.ends_with("#[default]"), "{embedded}");
        assert!(embedded.contains(&widget), "{embedded}");

        // Empty status-right -> widget alone.
        assert_eq!(merge_status_right("", &embedded), Some(embedded.clone()));
        assert_eq!(merge_status_right("   ", &embedded), Some(embedded.clone()));
        // Existing status-right -> prepended cleanly before trailing powerline pills.
        assert_eq!(
            merge_status_right("%H:%M", &embedded).as_deref(),
            Some(format!("{embedded} %H:%M").as_str())
        );
        assert_eq!(
            merge_status_right(" %H:%M", &embedded).as_deref(),
            Some(format!("{embedded} %H:%M").as_str())
        );
        // Already contains `tmux-status` -> idempotent None.
        assert_eq!(
            merge_status_right(
                "%H:%M #(agent-manager tmux-status --pane \"#{pane_id}\")",
                &embedded
            ),
            None
        );

        // Prefix hint formatting.
        assert_eq!(format_tmux_prefix_hint("C-b"), "^b");
        assert_eq!(format_tmux_prefix_hint("C-a"), "^a");
        assert_eq!(format_tmux_prefix_hint(""), "^b");
        assert_eq!(format_tmux_prefix_hint("M-Space"), "M-Space");

        // Pane memory flag parsing.
        assert_eq!(parse_pane_memory_flag("on"), Some(true));
        assert_eq!(parse_pane_memory_flag("TRUE"), Some(true));
        assert_eq!(parse_pane_memory_flag("off"), Some(false));
        assert_eq!(parse_pane_memory_flag("0"), Some(false));
        assert_eq!(parse_pane_memory_flag(""), None);
        assert_eq!(parse_pane_memory_flag("maybe"), None);

        // Dedicated standalone status bar: clean left badge, Fluxo B + shortcut hints on right,
        // and every command strictly session-scoped (`-t $3`, never `-g` or `-s`).
        let mut opts = base_opts(LaunchAgent::Antigravity);
        opts.current_dir = PathBuf::from("/Users/dev/my-project");
        let left = build_dedicated_status_left(&opts);
        assert!(left.contains("◆ my-project"), "{left}");
        assert!(left.contains("colour75"), "{left}");
        assert!(left.contains("client_prefix"), "{left}");

        let hints = build_shortcut_hints(&opts, "^b");
        assert!(hints.contains("^b a"), "{hints}");
        assert!(hints.contains("split"), "{hints}");
        assert!(hints.contains("^b A"), "{hints}");
        assert!(hints.contains("popup"), "{hints}");
        assert!(hints.contains("^b b"), "{hints}");
        assert!(hints.contains("bar"), "{hints}");

        let mut no_hints_opts = opts.clone();
        no_hints_opts.no_toggle_key = true;
        no_hints_opts.no_popup_key = true;
        no_hints_opts.no_status_key = true;
        assert!(build_shortcut_hints(&no_hints_opts, "^b").is_empty());

        let cmds = build_dedicated_status_bar_commands(
            "$3",
            Path::new("/usr/local/bin/agent-manager"),
            &opts,
            "^b",
        );
        assert_eq!(cmds.len(), 10);
        for cmd in &cmds {
            assert_eq!(cmd[0], "set-option");
            assert_eq!(cmd[1], "-t");
            assert_eq!(cmd[2], "$3");
            assert!(!cmd.contains(&"-g".to_owned()), "{cmd:?}");
            assert!(!cmd.contains(&"-s".to_owned()), "{cmd:?}");
        }
        assert!(cmds.iter().any(|c| c[3] == "status" && c[4] == "on"));
        assert!(
            cmds.iter()
                .any(|c| c[3] == "status-style" && c[4] == DEDICATED_STATUS_STYLE)
        );
        assert!(
            cmds.iter()
                .any(|c| c[3] == "status-left" && c[4].contains("◆ my-project"))
        );
        assert!(cmds.iter().any(|c| c[3] == "status-right"
            && c[4].contains("tmux-status")
            && c[4].contains("^b A")));
        assert!(cmds.iter().any(|c| c[3] == "window-status-current-format"));
        assert!(cmds.iter().any(|c| c[3] == "window-status-format"));

        // Session-scoped status interval / right / right-length builders never pass `-g`.
        assert_eq!(
            build_status_interval_args("$3", 2),
            vec!["set-option", "-t", "$3", "status-interval", "2"]
        );
        assert_eq!(
            build_status_right_args("$3", &widget),
            vec!["set-option", "-t", "$3", "status-right", &widget]
        );
        assert_eq!(
            build_status_right_length_args("$3", 120),
            vec!["set-option", "-t", "$3", "status-right-length", "120"]
        );

        // Status bar toggle keybinding is session-scoped (no `-g`) and guards user bindings.
        let bind = build_status_bind_args("b");
        assert_eq!(
            bind,
            vec![
                "bind-key",
                "-T",
                "prefix",
                "b",
                "if-shell",
                "-F",
                "#{==:#{status},off}",
                "set-option status on",
                "set-option status off",
            ]
        );
        assert!(should_bind_default_status_key(false, ""));
        assert!(should_bind_default_status_key(
            true,
            "bind-key -T prefix b if-shell -F '#{==:#{status},off}' 'set-option status on' 'set-option status off'"
        ));
        assert!(!should_bind_default_status_key(
            true,
            "bind-key -T prefix b last-window"
        ));

        // Extended-keys (`modifyOtherKeys` / `csi-u`) shift aliases for single uppercase letters.
        assert_eq!(extended_shift_key_aliases("A"), vec!["S-a", "S-A"]);
        assert_eq!(extended_shift_key_aliases("P"), vec!["S-p", "S-P"]);
        assert!(extended_shift_key_aliases("a").is_empty());
        assert!(extended_shift_key_aliases("M-a").is_empty());
        assert!(extended_shift_key_aliases("S-a").is_empty());
    }

    #[test]
    fn default_toggle_key_guard_never_clobbers_user_bindings() {
        // Exit code != 0 (unbound) -> bind.
        assert!(should_bind_default_key(false, ""));
        // Already bound to our own tmux-toggle -> safe to refresh binary path.
        assert!(should_bind_default_key(
            true,
            "bind-key -T prefix a run-shell -b '/usr/local/bin/agent-manager tmux-toggle \"#{pane_id}\"'"
        ));
        // Bound to an unrelated user command -> do NOT clobber.
        assert!(!should_bind_default_key(
            true,
            "bind-key -T prefix a send-prefix"
        ));
    }

    #[test]
    fn popup_keybinding_and_guard_never_clobber_user_bindings() {
        let bind = build_popup_bind_args("A", Path::new("/usr/local/bin/agent-manager"));
        assert_eq!(
            bind,
            vec![
                "bind-key",
                "-T",
                "prefix",
                "A",
                "run-shell",
                "-b",
                "/usr/local/bin/agent-manager tmux-popup -c \"#{client_name}\" \"#{pane_id}\"",
            ]
        );
        let bind_spaced = build_popup_bind_args("p", Path::new("/opt/my tools/agent-manager"));
        assert_eq!(
            bind_spaced[6],
            "\"/opt/my tools/agent-manager\" tmux-popup -c \"#{client_name}\" \"#{pane_id}\""
        );

        assert!(should_bind_default_popup_key(false, ""));
        assert!(should_bind_default_popup_key(
            true,
            "bind-key -T prefix A run-shell -b '/usr/local/bin/agent-manager tmux-popup -c \"#{client_name}\" \"#{pane_id}\"'"
        ));
        assert!(!should_bind_default_popup_key(
            true,
            "bind-key -T prefix A command-prompt"
        ));
    }

    #[test]
    fn adapt_monitor_args_for_popup_strips_split_flags_and_enforces_boxes_only() {
        let saved: Vec<String> = [
            "--source",
            "claude",
            "--project",
            "/tmp/proj",
            "--logs",
            "--log-lines",
            "5",
            "--session",
            "11111111-2222-4333-8444-555555555555",
            "--wait",
            "--follow",
            "--tmux-auto-resize",
            "--tmux-agent-pane",
            "%3",
            "--watch-pid",
            "999",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let adapted = adapt_monitor_args_for_popup(&saved);
        assert!(adapted.contains(&"--boxes-only".to_owned()));
        assert!(!adapted.contains(&"--logs".to_owned()));
        assert!(!adapted.contains(&"--log-lines".to_owned()));
        assert!(!adapted.contains(&"--tmux-auto-resize".to_owned()));
        assert!(!adapted.contains(&"--tmux-agent-pane".to_owned()));
        assert!(adapted.windows(2).any(|w| w == ["--source", "claude"]));
        assert!(
            adapted
                .windows(2)
                .any(|w| w == ["--session", "11111111-2222-4333-8444-555555555555"])
        );
        assert!(adapted.contains(&"--follow".to_owned()));

        let parsed =
            crate::cli::parse(adapted, PathBuf::from("/tmp")).expect("valid popup panel args");
        assert!(
            matches!(parsed, crate::cli::Command::Panel(_, o) if o.boxes_only && !o.logs && !o.tmux_auto_resize)
        );
    }

    #[test]
    fn adhoc_popup_and_display_popup_args_are_valid() {
        let monitor_args = build_adhoc_popup_monitor_args(Path::new("/tmp/my repo"), Some(4242));
        let parsed = crate::cli::parse(monitor_args.clone(), PathBuf::from("/tmp"))
            .expect("valid adhoc popup args");
        assert!(matches!(
            parsed,
            crate::cli::Command::Panel(_, o) if o.boxes_only && !o.logs && o.wait && o.follow
        ));

        let env = ForwardedEnv {
            path: None,
            colorterm: Some("truecolor".to_owned()),
            home: None,
            xdg_data_home: None,
            xdg_config_home: None,
        };
        let popup = build_display_popup_args(
            "85%",
            "55%",
            Some("/dev/ttys001"),
            Path::new("/tmp/my repo"),
            true,
            &env,
            Path::new("/usr/local/bin/agent-manager"),
            &monitor_args,
        );
        assert_eq!(popup[0], "display-popup");
        assert!(popup.contains(&"-E".to_owned()));
        assert!(popup.contains(&"-B".to_owned()));
        assert!(popup.windows(2).any(|w| w == ["-c", "/dev/ttys001"]));
        assert!(popup.windows(2).any(|w| w == ["-w", "85%"]));
        assert!(popup.windows(2).any(|w| w == ["-h", "55%"]));
        assert!(popup.windows(2).any(|w| w == ["-d", "/tmp/my repo"]));
        assert!(popup.windows(2).any(|w| w == ["-e", "COLORTERM=truecolor"]));
    }

    #[test]
    fn adhoc_monitor_args_are_valid_cli_panel_arguments() {
        let args = build_adhoc_monitor_args(Path::new("/tmp/my repo"), "%7", Some(4242));
        assert!(args.windows(2).any(|w| w == ["--source", "auto"]));
        assert!(args.windows(2).any(|w| w == ["--project", "/tmp/my repo"]));
        assert!(args.contains(&"--logs".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--log-lines", "5"]));
        assert!(args.contains(&"--wait".to_owned()));
        assert!(args.contains(&"--follow".to_owned()));
        assert!(args.contains(&"--tmux-auto-resize".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--tmux-agent-pane", "%7"]));
        assert!(args.windows(2).any(|w| w == ["--watch-pid", "4242"]));

        let parsed = crate::cli::parse(args, PathBuf::from("/tmp")).expect("valid panel args");
        assert!(matches!(parsed, crate::cli::Command::Panel(_, _)));
    }

    #[test]
    fn toggle_pane_state_and_pane_list_parsing() {
        // Ordinary pane with all `@am_*` options unset.
        let ordinary = parse_toggle_pane_state("%3|@1|42|8888||||").unwrap();
        assert_eq!(ordinary.pane_id, "%3");
        assert_eq!(ordinary.window_id, "@1");
        assert_eq!(ordinary.pane_height, 42);
        assert_eq!(ordinary.pane_pid, Some(8888));
        assert_eq!(ordinary.agent_pane, None);
        assert_eq!(ordinary.footer_pane, None);
        assert_eq!(ordinary.stored_height, None);
        assert_eq!(ordinary.watch_pid, None);

        // Footer pane back-pointer (`@am_agent_pane != pane_id`).
        let footer = parse_toggle_pane_state("%4|@1|13|9999|%3|||").unwrap();
        assert_eq!(footer.pane_id, "%4");
        assert_eq!(footer.agent_pane.as_deref(), Some("%3"));
        assert_eq!(footer.footer_pane, None);

        // Launched agent pane with active footer and watch PID.
        let agent = parse_toggle_pane_state("%3|@1|28|8888|%3|%4|13|8888").unwrap();
        assert_eq!(agent.agent_pane.as_deref(), Some("%3"));
        assert_eq!(agent.footer_pane.as_deref(), Some("%4"));
        assert_eq!(agent.stored_height, Some(13));
        assert_eq!(agent.watch_pid, Some(8888));

        assert!(pane_exists_in_list("%1\n%3\n%4\n", "%4"));
        assert!(!pane_exists_in_list("%1\n%3\n", "%4"));

        let geom = parse_pane_target_geometry("%5 @2 36", 40).unwrap();
        assert_eq!(geom, ("%5".to_owned(), "@2".to_owned(), 36));
        let geom_fallback = parse_pane_target_geometry("%5 @2", 40).unwrap();
        assert_eq!(geom_fallback, ("%5".to_owned(), "@2".to_owned(), 40));
    }

    #[test]
    fn sanitize_tmux_name_strips_special_chars() {
        assert_eq!(sanitize_tmux_name("agent-manager"), "agent-manager");
        assert_eq!(sanitize_tmux_name("my.proj:v2"), "my-proj-v2");
        assert_eq!(sanitize_tmux_name("///"), "session");
    }

    #[test]
    fn memory_launch_injection_disabled_and_per_agent_behavior() {
        let base_args = vec![
            "--session-id".to_owned(),
            "11111111-2222-4333-8444-555555555555".to_owned(),
            "--model".to_owned(),
            "opus".to_owned(),
        ];
        let monitor_bin = Path::new("/usr/local/bin/agent-manager");
        let project_dir = Path::new("/tmp/sample-project");
        let vault_dir = Path::new("/tmp/custom-vault");

        // Disabled -> zero args, zero env, zero disk writes even for Antigravity without bundle root.
        for agent in [
            LaunchAgent::Claude,
            LaunchAgent::OpenCode,
            LaunchAgent::Antigravity,
            LaunchAgent::Codex,
        ] {
            let inj = apply_memory_launch_injection(
                agent,
                &base_args,
                false,
                false,
                monitor_bin,
                project_dir,
                Some(vault_dir),
                None,
            );
            assert_eq!(inj.agent_args, base_args);
            assert!(inj.extra_agent_env.is_empty());
            assert_eq!(inj.mode, MemoryInjectionMode::Disabled);
        }

        // Globally installed -> never duplicates MCP config or routing prompt for any agent.
        for agent in [
            LaunchAgent::Claude,
            LaunchAgent::OpenCode,
            LaunchAgent::Antigravity,
            LaunchAgent::Codex,
        ] {
            let inj = apply_memory_launch_injection(
                agent,
                &base_args,
                true,
                true,
                monitor_bin,
                project_dir,
                Some(vault_dir),
                None,
            );
            assert_eq!(inj.agent_args, base_args);
            assert!(inj.extra_agent_env.is_empty());
            assert_eq!(inj.mode, MemoryInjectionMode::InstalledGlobal);
        }

        // Claude enabled (not globally installed) -> prepends --mcp-config and --append-system-prompt while preserving --session-id & user args.
        let claude = apply_memory_launch_injection(
            LaunchAgent::Claude,
            &base_args,
            true,
            false,
            monitor_bin,
            project_dir,
            Some(vault_dir),
            None,
        );
        assert_eq!(claude.mode, MemoryInjectionMode::Ephemeral);
        assert_eq!(claude.agent_args[0], "--mcp-config");
        let mcp_json: serde_json::Value =
            serde_json::from_str(&claude.agent_args[1]).expect("valid claude mcp json");
        assert_eq!(
            mcp_json["mcpServers"]["agent-memory"]["command"],
            "/usr/local/bin/agent-manager"
        );
        assert_eq!(mcp_json["mcpServers"]["agent-memory"]["args"][0], "memory");
        assert_eq!(mcp_json["mcpServers"]["agent-memory"]["args"][1], "mcp");
        assert_eq!(claude.agent_args[2], "--append-system-prompt");
        assert!(claude.agent_args[3].contains("memory_brief"));
        assert_eq!(&claude.agent_args[4..], base_args.as_slice());
        assert!(claude.extra_agent_env.is_empty());

        // OpenCode enabled (not globally installed) -> merges OPENCODE_CONFIG_CONTENT into extra_agent_env without touching args.
        let opencode = apply_memory_launch_injection(
            LaunchAgent::OpenCode,
            &base_args,
            true,
            false,
            monitor_bin,
            project_dir,
            Some(vault_dir),
            Some(r#"{"theme":"dark","mcp":{"other":{"type":"local"}}}"#),
        );
        assert_eq!(opencode.mode, MemoryInjectionMode::Ephemeral);
        assert_eq!(opencode.agent_args, base_args);
        assert_eq!(opencode.extra_agent_env.len(), 1);
        assert_eq!(opencode.extra_agent_env[0].0, "OPENCODE_CONFIG_CONTENT");
        let oc_json: serde_json::Value =
            serde_json::from_str(&opencode.extra_agent_env[0].1).expect("valid opencode json");
        assert_eq!(oc_json["theme"], "dark");
        assert!(oc_json["mcp"]["other"].is_object());
        assert_eq!(oc_json["mcp"]["agent-memory"]["type"], "local");
        assert_eq!(oc_json["mcp"]["agent-memory"]["enabled"], true);

        // extra_agent_env is forwarded to tmux new-session and new-window, never split-window footer.
        let env = ForwardedEnv::default();
        let sess = build_new_session_args(
            "s1",
            "opencode",
            project_dir,
            (120, 40),
            &env,
            &AgentEnvSync::default(),
            &opencode.extra_agent_env,
            Path::new("/usr/bin/opencode"),
            &opencode.agent_args,
        );
        assert!(
            sess.iter()
                .any(|a| a.starts_with("OPENCODE_CONFIG_CONTENT="))
        );
        let win = build_new_window_args(
            "opencode",
            project_dir,
            &env,
            &AgentEnvSync::default(),
            &opencode.extra_agent_env,
            Path::new("/usr/bin/opencode"),
            &opencode.agent_args,
        );
        assert!(
            win.iter()
                .any(|a| a.starts_with("OPENCODE_CONFIG_CONTENT="))
        );

        // Antigravity not globally installed -> reports MissingGlobalInstall without writing any agy-bundle.
        let agy_missing = apply_memory_launch_injection(
            LaunchAgent::Antigravity,
            &["--model".to_owned(), "gemini".to_owned()],
            true,
            false,
            monitor_bin,
            project_dir,
            Some(vault_dir),
            None,
        );
        assert_eq!(agy_missing.mode, MemoryInjectionMode::MissingGlobalInstall);
        assert_eq!(agy_missing.agent_args, vec!["--model", "gemini"]);
        assert!(agy_missing.extra_agent_env.is_empty());

        // Codex not globally installed -> injects ephemeral `-c mcp_servers.agent-memory.*` overrides.
        let codex = apply_memory_launch_injection(
            LaunchAgent::Codex,
            &["-m".to_owned(), "gpt-6.3-astra".to_owned()],
            true,
            false,
            monitor_bin,
            project_dir,
            Some(vault_dir),
            None,
        );
        assert_eq!(codex.mode, MemoryInjectionMode::Ephemeral);
        assert!(codex.extra_agent_env.is_empty());
        assert_eq!(codex.agent_args[0], "-c");
        assert!(codex.agent_args[1].starts_with("mcp_servers.agent-memory.command="));
        assert_eq!(codex.agent_args[2], "-c");
        assert!(codex.agent_args[3].starts_with("mcp_servers.agent-memory.args="));
        assert!(codex.agent_args[3].contains("\"--agent\", \"codex\""));
        assert_eq!(&codex.agent_args[4..], &["-m", "gpt-6.3-astra"]);
    }

    #[test]
    fn codex_correlation_modes_cover_fresh_resume_last_picker_and_fork() {
        let existing = vec!["old-1".to_owned(), "old-2".to_owned()];
        let uuid = "01a274d0-215b-7cf2-9953-ab5e51416082".to_owned();

        // Fresh launch -> WaitNew excluding pre-existing sessions.
        let fresh = plan_correlation(
            LaunchAgent::Codex,
            &["-m".to_owned(), "gpt-6.3-astra".to_owned()],
            5000,
            &existing,
            || panic!("no uuid gen for codex"),
        );
        assert_eq!(
            fresh.binding,
            SessionBinding::WaitNew {
                after_ms: 5000,
                exclude_sessions: existing.clone(),
            }
        );

        // `codex resume <UUID>` -> ExplicitSession.
        let resumed = plan_correlation(
            LaunchAgent::Codex,
            &["resume".to_owned(), uuid.clone()],
            5000,
            &existing,
            || panic!("no uuid gen for codex"),
        );
        assert_eq!(resumed.binding, SessionBinding::ExplicitSession(uuid));

        // `codex -m gpt-6.3-astra resume --last` -> LatestInProject.
        let last = plan_correlation(
            LaunchAgent::Codex,
            &[
                "-m".to_owned(),
                "gpt-6.3-astra".to_owned(),
                "resume".to_owned(),
                "--last".to_owned(),
            ],
            5000,
            &existing,
            || panic!("no uuid gen for codex"),
        );
        assert_eq!(last.binding, SessionBinding::LatestInProject);

        // Bare `codex resume` picker -> WaitNew without excluding existing sessions.
        let picker = plan_correlation(
            LaunchAgent::Codex,
            &["resume".to_owned()],
            5000,
            &existing,
            || panic!("no uuid gen for codex"),
        );
        assert_eq!(
            picker.binding,
            SessionBinding::WaitNew {
                after_ms: 5000,
                exclude_sessions: Vec::new(),
            }
        );

        // `codex fork --last` -> WaitNew excluding existing sessions.
        let forked = plan_correlation(
            LaunchAgent::Codex,
            &["fork".to_owned(), "--last".to_owned()],
            6000,
            &existing,
            || panic!("no uuid gen for codex"),
        );
        assert_eq!(
            forked.binding,
            SessionBinding::WaitNew {
                after_ms: 6000,
                exclude_sessions: existing,
            }
        );
    }

    #[test]
    fn pin_monitor_argv_to_session_rewrites_wait_new_and_parses_cleanly() {
        let initial = vec![
            "--source".to_owned(),
            "antigravity".to_owned(),
            "--project".to_owned(),
            "/Users/dev/repo".to_owned(),
            "--logs".to_owned(),
            "--wait-new".to_owned(),
            "--after".to_owned(),
            "1700000000000".to_owned(),
            "--exclude-session".to_owned(),
            "old-1".to_owned(),
            "--exclude-session".to_owned(),
            "old-2".to_owned(),
            "--follow".to_owned(),
            "--tmux-agent-pane".to_owned(),
            "%12".to_owned(),
        ];
        let pinned = pin_monitor_argv_to_session(&initial, "new-conv-42");
        assert!(!pinned.iter().any(|a| a == "--wait-new"));
        assert!(!pinned.iter().any(|a| a == "--after"));
        assert!(!pinned.iter().any(|a| a == "--exclude-session"));
        assert!(pinned.windows(2).any(|w| w == ["--session", "new-conv-42"]));
        assert!(pinned.iter().any(|a| a == "--wait"));

        let parsed =
            crate::cli::parse(pinned.clone(), PathBuf::from("/tmp")).expect("valid pinned argv");
        assert!(
            matches!(parsed, crate::cli::Command::Panel(t, o) if t.request.session.as_deref() == Some("new-conv-42") && o.wait && !o.wait_new)
        );

        // Re-pinning after `/clear` replaces the old session ID cleanly.
        let repinned = pin_monitor_argv_to_session(&pinned, "newer-conv-99");
        assert_eq!(
            repinned
                .iter()
                .filter(|a| a.as_str() == "--session")
                .count(),
            1
        );
        assert!(
            repinned
                .windows(2)
                .any(|w| w == ["--session", "newer-conv-99"])
        );
    }

    #[test]
    fn parse_sibling_pane_claims_tracks_other_panes_and_waiting_siblings() {
        let argv_pinned = serde_json::to_string(&[
            "--source",
            "claude",
            "--session",
            "uuid-from-argv",
            "--wait",
        ])
        .unwrap();
        let argv_waiting =
            serde_json::to_string(&["--source", "antigravity", "--wait-new", "--after", "100"])
                .unwrap();
        let raw = format!(
            "%1\t%1\tuuid-mine\t/work/repo\t{argv_pinned}\n\
             %2\t%1\t\t\t\n\
             %3\t%3\tuuid-sibling-1\t/work/repo\t{argv_waiting}\n\
             %4\t%4\t\t/work/repo\t{argv_pinned}\n\
             %5\t%5\t\t/work/repo\t{argv_waiting}\n\
             %6\t%6\t\t/work/other-repo\t{argv_waiting}\n"
        );

        let claims = parse_sibling_pane_claims(&raw, Some("%1"), Path::new("/work/repo"));
        assert!(!claims.claimed_sessions.contains("uuid-mine"));
        assert!(claims.claimed_sessions.contains("uuid-sibling-1"));
        assert!(claims.claimed_sessions.contains("uuid-from-argv"));
        assert!(claims.has_waiting_sibling_in_project);

        // Excluding `%5` leaves no waiting sibling in `/work/repo` (`%6` is in another repo).
        let claims_from_5 = parse_sibling_pane_claims(&raw, Some("%5"), Path::new("/work/repo"));
        assert!(claims_from_5.claimed_sessions.contains("uuid-mine"));
        assert!(claims_from_5.claimed_sessions.contains("uuid-sibling-1"));
        assert!(!claims_from_5.has_waiting_sibling_in_project);
    }

    #[test]
    fn parse_and_resolve_tmux_environment_overlays_session_and_removals() {
        let global = parse_tmux_show_environment(
            "ACTIVE_PROFILE=issuerdirect\n\
             GIT_SSH_COMMAND=ssh -i /home/dev/.ssh/issuerdirect -o IdentitiesOnly=yes\n\
             KUBECONFIG=/home/dev/.kube/issuerdirect\n\
             HOME=/home/dev\n\
             -DISPLAY\n\
             INVALID-KEY=ignored\n",
        );
        assert_eq!(
            global.get("ACTIVE_PROFILE"),
            Some(&TmuxEnvEntry::Set("issuerdirect".to_owned()))
        );
        assert_eq!(
            global.get("GIT_SSH_COMMAND"),
            Some(&TmuxEnvEntry::Set(
                "ssh -i /home/dev/.ssh/issuerdirect -o IdentitiesOnly=yes".to_owned()
            ))
        );
        assert_eq!(global.get("DISPLAY"), Some(&TmuxEnvEntry::Removed));
        assert!(!global.contains_key("INVALID-KEY"));

        let session = parse_tmux_show_environment(
            "ACTIVE_PROFILE=pravaler\n\
             -KUBECONFIG\n\
             EXTRA_SESSION=1\n",
        );

        // Standalone (`session = None`): keeps global Set entries only.
        let standalone = resolve_effective_tmux_env(&global, None);
        assert_eq!(
            standalone.get("ACTIVE_PROFILE").map(String::as_str),
            Some("issuerdirect")
        );
        assert_eq!(
            standalone.get("KUBECONFIG").map(String::as_str),
            Some("/home/dev/.kube/issuerdirect")
        );
        assert!(!standalone.contains_key("DISPLAY"));

        // Inside tmux (`session = Some`): overlays Set and deletes Removed.
        let effective = resolve_effective_tmux_env(&global, Some(&session));
        assert_eq!(
            effective.get("ACTIVE_PROFILE").map(String::as_str),
            Some("pravaler")
        );
        assert!(!effective.contains_key("KUBECONFIG"));
        assert_eq!(
            effective.get("EXTRA_SESSION").map(String::as_str),
            Some("1")
        );
        assert_eq!(effective.get("HOME").map(String::as_str), Some("/home/dev"));
    }

    #[test]
    fn agent_env_sync_preserves_caller_profile_and_unsets_stale_tmux_vars() {
        let mut caller = BTreeMap::new();
        caller.insert("HOME".to_owned(), "/home/dev".to_owned());
        caller.insert("PATH".to_owned(), "/custom/bin:/usr/bin".to_owned());
        caller.insert("ACTIVE_PROFILE".to_owned(), "personal".to_owned());
        caller.insert("GIT_AUTHOR_EMAIL".to_owned(), "me@personal.dev".to_owned());
        caller.insert("LESS".to_owned(), "-FRX".to_owned());
        // Tmux/shell-managed keys must never be synced or unset.
        caller.insert("TERM".to_owned(), "xterm-ghostty".to_owned());
        caller.insert("TERM_PROGRAM".to_owned(), "ghostty".to_owned());
        caller.insert("TMUX".to_owned(), "/tmp/tmux,1,0".to_owned());
        caller.insert("TMUX_PANE".to_owned(), "%5".to_owned());
        caller.insert("SHLVL".to_owned(), "3".to_owned());
        caller.insert("PWD".to_owned(), "/work/repo".to_owned());

        let mut tmux_env = BTreeMap::new();
        tmux_env.insert("HOME".to_owned(), "/home/dev".to_owned()); // unchanged
        tmux_env.insert("PATH".to_owned(), "/old/bin:/usr/bin".to_owned()); // changed
        tmux_env.insert("ACTIVE_PROFILE".to_owned(), "issuerdirect".to_owned()); // stale
        tmux_env.insert(
            "GIT_SSH_COMMAND".to_owned(),
            "ssh -i /home/dev/.ssh/issuerdirect".to_owned(),
        ); // absent from caller -> must unset
        tmux_env.insert(
            "KUBECONFIG".to_owned(),
            "/home/dev/.kube/issuerdirect".to_owned(),
        ); // absent from caller -> must unset
        tmux_env.insert("TERM".to_owned(), "tmux-256color".to_owned());
        tmux_env.insert("TERM_PROGRAM".to_owned(), "tmux".to_owned());
        tmux_env.insert("OPENCODE_CONFIG_CONTENT".to_owned(), "{}".to_owned());

        let extra = vec![(
            "OPENCODE_CONFIG_CONTENT".to_owned(),
            r#"{"mcp":{}}"#.to_owned(),
        )];

        // No running tmux server -> empty sync.
        assert!(AgentEnvSync::compute(&caller, None, &extra).is_empty());

        let sync = AgentEnvSync::compute(&caller, Some(&tmux_env), &extra);
        assert_eq!(
            sync.set_vars,
            vec![
                ("ACTIVE_PROFILE".to_owned(), "personal".to_owned()),
                ("GIT_AUTHOR_EMAIL".to_owned(), "me@personal.dev".to_owned()),
                ("LESS".to_owned(), "-FRX".to_owned()),
                ("PATH".to_owned(), "/custom/bin:/usr/bin".to_owned()),
            ]
        );
        assert_eq!(
            sync.unset_vars,
            vec!["GIT_SSH_COMMAND".to_owned(), "KUBECONFIG".to_owned()]
        );

        let forwarded = ForwardedEnv {
            path: Some("/custom/bin:/usr/bin".to_owned()),
            colorterm: Some("truecolor".to_owned()),
            home: Some("/home/dev".to_owned()),
            xdg_data_home: None,
            xdg_config_home: None,
        };
        let sess_args = build_new_session_args(
            "am-agy-repo-1234",
            "agy",
            Path::new("/work/repo"),
            (120, 40),
            &forwarded,
            &sync,
            &extra,
            Path::new("/opt/bin/agy"),
            &["--model".to_owned(), "gemini".to_owned()],
        );
        // PATH is emitted once (from ForwardedEnv, not duplicated by AgentEnvSync).
        assert_eq!(
            sess_args.iter().filter(|a| a.starts_with("PATH=")).count(),
            1,
            "{sess_args:?}"
        );
        assert!(
            sess_args
                .windows(2)
                .any(|w| w == ["-e", "ACTIVE_PROFILE=personal"])
        );
        assert!(
            sess_args
                .windows(2)
                .any(|w| w == ["-e", "GIT_AUTHOR_EMAIL=me@personal.dev"])
        );
        assert!(sess_args.windows(2).any(|w| w == ["-e", "LESS=-FRX"]));
        assert!(!sess_args.iter().any(|a| a.starts_with("TERM=")));
        assert!(!sess_args.iter().any(|a| a.starts_with("TERM_PROGRAM=")));
        assert!(!sess_args.iter().any(|a| a.starts_with("TMUX=")));
        assert!(!sess_args.iter().any(|a| a.starts_with("TMUX_PANE=")));

        let sep = sess_args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &sess_args[sep + 1..],
            &[
                "/usr/bin/env",
                "-u",
                "GIT_SSH_COMMAND",
                "-u",
                "KUBECONFIG",
                "/opt/bin/agy",
                "--model",
                "gemini",
            ]
        );

        // `new-window` applies the exact same `-e` and `/usr/bin/env -u` overrides.
        let win_args = build_new_window_args(
            "agy",
            Path::new("/work/repo"),
            &forwarded,
            &sync,
            &extra,
            Path::new("/opt/bin/agy"),
            &[],
        );
        assert!(
            win_args
                .windows(2)
                .any(|w| w == ["-e", "ACTIVE_PROFILE=personal"])
        );
        let win_sep = win_args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &win_args[win_sep + 1..],
            &[
                "/usr/bin/env",
                "-u",
                "GIT_SSH_COMMAND",
                "-u",
                "KUBECONFIG",
                "/opt/bin/agy",
            ]
        );

        // Session-scoped `set-environment` uses `-t $9`, `--` (safe for `-FRX`), `-r` for removals, and never `-g`.
        let cmds = build_session_env_commands("$9", &sync);
        assert!(cmds.iter().all(|c| !c.contains(&"-g".to_owned())));
        assert!(cmds.contains(&vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            "$9".to_owned(),
            "--".to_owned(),
            "ACTIVE_PROFILE".to_owned(),
            "personal".to_owned(),
        ]));
        assert!(cmds.contains(&vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            "$9".to_owned(),
            "--".to_owned(),
            "LESS".to_owned(),
            "-FRX".to_owned(),
        ]));
        assert!(cmds.contains(&vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            "$9".to_owned(),
            "-r".to_owned(),
            "--".to_owned(),
            "GIT_SSH_COMMAND".to_owned(),
        ]));
        assert!(cmds.contains(&vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            "$9".to_owned(),
            "-r".to_owned(),
            "--".to_owned(),
            "KUBECONFIG".to_owned(),
        ]));
    }

    #[test]
    fn agent_env_sync_respects_budget_and_redacts_secrets_in_dry_run_preview() {
        let sync = AgentEnvSync {
            set_vars: vec![
                ("ACTIVE_PROFILE".to_owned(), "personal".to_owned()),
                ("GIANT_BLOB".to_owned(), "x".repeat(20_000)),
                ("GH_TOKEN".to_owned(), "ghp_topsecret123".to_owned()),
                (
                    "AWS_SECRET_ACCESS_KEY".to_owned(),
                    "aws_secret_xyz".to_owned(),
                ),
            ],
            unset_vars: vec!["GIT_SSH_COMMAND".to_owned()],
        };
        let (sets, unsets) = sync.budgeted_pane_overrides(&ForwardedEnv::default(), 256);
        assert_eq!(unsets, vec!["GIT_SSH_COMMAND".to_owned()]);
        assert!(sets.iter().any(|(k, _)| *k == "ACTIVE_PROFILE"));
        assert!(sets.iter().any(|(k, _)| *k == "GH_TOKEN"));
        assert!(!sets.iter().any(|(k, _)| *k == "GIANT_BLOB"));

        let create = build_new_session_args(
            "s1",
            "claude",
            Path::new("/tmp/repo"),
            (120, 40),
            &ForwardedEnv::default(),
            &sync,
            &[],
            Path::new("/usr/bin/claude"),
            &[],
        );
        let preview = format_redacted_tmux_preview(Path::new("/usr/bin/tmux"), &create);
        assert!(preview.contains("ACTIVE_PROFILE=personal"), "{preview}");
        assert!(preview.contains("GH_TOKEN=<redacted>"), "{preview}");
        assert!(
            preview.contains("AWS_SECRET_ACCESS_KEY=<redacted>"),
            "{preview}"
        );
        assert!(!preview.contains("ghp_topsecret123"), "{preview}");
        assert!(!preview.contains("aws_secret_xyz"), "{preview}");
    }
}
