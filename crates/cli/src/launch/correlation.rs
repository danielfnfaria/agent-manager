use crate::cli::{DEFAULT_LAUNCH_LOG_LINES, LaunchAgent, LaunchOptions};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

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

/// Inputs for [`apply_memory_launch_injection`].
pub struct MemoryInjectionRequest<'a> {
    pub agent: LaunchAgent,
    pub base_agent_args: &'a [String],
    pub memory_enabled: bool,
    pub already_installed: bool,
    pub monitor_bin: &'a Path,
    pub project_dir: &'a Path,
    pub vault_dir: Option<&'a Path>,
    pub existing_opencode_env: Option<&'a str>,
}

pub(super) const fn to_install_agent(agent: LaunchAgent) -> memory::InstallAgent {
    match agent {
        LaunchAgent::Claude => memory::InstallAgent::Claude,
        LaunchAgent::Antigravity => memory::InstallAgent::Antigravity,
        LaunchAgent::OpenCode => memory::InstallAgent::OpenCode,
        LaunchAgent::Codex => memory::InstallAgent::Codex,
    }
}

/// Applies MCP memory injection to `req.base_agent_args` for `req.agent`.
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
pub fn apply_memory_launch_injection(req: &MemoryInjectionRequest<'_>) -> MemoryLaunchInjection {
    if req.already_installed && req.memory_enabled {
        return MemoryLaunchInjection {
            agent_args: req.base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::InstalledGlobal,
        };
    }

    if !req.memory_enabled {
        return MemoryLaunchInjection {
            agent_args: req.base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::Disabled,
        };
    }

    match req.agent {
        LaunchAgent::Claude => {
            let mcp_json =
                memory::build_claude_mcp_json(req.monitor_bin, req.project_dir, req.vault_dir);
            let mut agent_args = Vec::with_capacity(req.base_agent_args.len() + 4);
            agent_args.push("--mcp-config".to_owned());
            agent_args.push(mcp_json);
            agent_args.push("--append-system-prompt".to_owned());
            agent_args.push(memory::MEMORY_ROUTING_INSTRUCTIONS.to_owned());
            agent_args.extend(req.base_agent_args.iter().cloned());
            MemoryLaunchInjection {
                agent_args,
                extra_agent_env: Vec::new(),
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
        LaunchAgent::OpenCode => {
            let config_json = memory::build_opencode_config_json(
                req.monitor_bin,
                req.project_dir,
                req.vault_dir,
                req.existing_opencode_env,
            );
            MemoryLaunchInjection {
                agent_args: req.base_agent_args.to_vec(),
                extra_agent_env: vec![("OPENCODE_CONFIG_CONTENT".to_owned(), config_json)],
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
        LaunchAgent::Antigravity => MemoryLaunchInjection {
            agent_args: req.base_agent_args.to_vec(),
            extra_agent_env: Vec::new(),
            mode: MemoryInjectionMode::MissingGlobalInstall,
        },
        LaunchAgent::Codex => {
            let mut agent_args = memory::build_codex_mcp_config_overrides(
                req.monitor_bin,
                req.project_dir,
                req.vault_dir,
            );
            agent_args.extend(req.base_agent_args.iter().cloned());
            MemoryLaunchInjection {
                agent_args,
                extra_agent_env: Vec::new(),
                mode: MemoryInjectionMode::Ephemeral,
            }
        }
    }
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

const CODEX_VALUE_FLAGS: &[&str] = &[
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

fn codex_first_subcommand(user_args: &[String]) -> Option<(&str, usize)> {
    let mut i = 0usize;
    while i < user_args.len() {
        let arg = user_args[i].as_str();
        if arg == "--" {
            break;
        }
        if CODEX_VALUE_FLAGS.contains(&arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some((arg, i + 1));
    }
    None
}

fn parse_codex_resume_binding(
    user_args: &[String],
    start_idx: usize,
    now_ms: i64,
) -> SessionBinding {
    let mut has_last = false;
    let mut explicit_id: Option<String> = None;
    let mut j = start_idx;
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
        if CODEX_VALUE_FLAGS.contains(&arg) {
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
        SessionBinding::WaitNew {
            after_ms: now_ms,
            exclude_sessions: Vec::new(),
        }
    }
}

fn plan_codex_correlation(
    user_args: &[String],
    now_ms: i64,
    snapshot_ids: &[String],
) -> CorrelationPlan {
    let binding = match codex_first_subcommand(user_args) {
        Some(("resume", sub_idx)) => parse_codex_resume_binding(user_args, sub_idx, now_ms),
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
    build_monitor_args_with_root(opts, binding, watch_pid, agent_pane, None)
}

/// Builds the CLI arguments passed to the `agent-manager` footer pane, optionally
/// pinning `--root <dir>` (e.g. `$CLAUDE_CONFIG_DIR` or `$CODEX_HOME`) so the
/// footer, `tmux-toggle` respawns, floating popups, and `tmux-status` stay bound
/// to the launched profile's data directory even inside a shared tmux session.
pub fn build_monitor_args_with_root(
    opts: &LaunchOptions,
    binding: &SessionBinding,
    watch_pid: Option<u32>,
    agent_pane: Option<&str>,
    root: Option<&Path>,
) -> Vec<String> {
    let mut args = vec!["--source".to_owned(), opts.agent.source_flag().to_owned()];
    if let Some(dir) = root.filter(|p| !p.as_os_str().is_empty()) {
        args.push("--root".to_owned());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("--project".to_owned());
    args.push(opts.current_dir.to_string_lossy().into_owned());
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
