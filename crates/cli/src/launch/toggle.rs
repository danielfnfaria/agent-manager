use super::correlation::{
    DEFAULT_LOGS_FOOTER_HEIGHT, adapt_monitor_args_for_popup, build_adhoc_monitor_args,
    build_adhoc_popup_monitor_args, clamp_footer_height,
};
use super::env::{AgentEnvSync, ForwardedEnv, MAX_PANE_ENV_SYNC_BYTES, resolve_in_path};
use super::tmux::{
    DisplayPopupSpec, MAX_TERMINAL_TITLE_CHARS, build_display_popup_args, build_split_footer_args,
    query_pane_format, run_tmux_output, run_tmux_quiet, sanitize_terminal_title,
    set_or_unset_pane_option, set_pane_option, unset_pane_option,
};
use crate::cli::TmuxPopupOptions;
use monitor::tui::event_loop::is_pid_alive;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
const OPT_ENV_SYNC: &str = "@am_env_sync";
const OPT_SESSION_TITLE: &str = "@am_session_title";

pub(super) struct PaneToggleMetadata<'a> {
    pub agent_pane: &'a str,
    pub footer_pane: &'a str,
    pub height: u16,
    pub cwd: &'a Path,
    pub monitor_args: &'a [String],
    pub watch_pid: Option<u32>,
    pub session_id: Option<&'a str>,
    pub memory_enabled: Option<bool>,
    pub vault_dir: Option<&'a Path>,
}

pub(super) fn store_pane_toggle_metadata(tmux_bin: &Path, meta: &PaneToggleMetadata<'_>) {
    let height_str = meta.height.to_string();
    let cwd_str = meta.cwd.to_string_lossy();
    let argv_json = serde_json::to_string(meta.monitor_args).unwrap_or_else(|_| "[]".to_owned());
    let pid_str = meta.watch_pid.map(|p| p.to_string());
    let session_id = meta.session_id.filter(|s| !s.is_empty());
    let memory_val = meta.memory_enabled.map(|e| if e { "on" } else { "off" });
    let vault_str = meta.vault_dir.map(|d| d.to_string_lossy().into_owned());

    set_pane_option(tmux_bin, meta.agent_pane, OPT_AGENT_PANE, meta.agent_pane);
    set_pane_option(tmux_bin, meta.agent_pane, OPT_FOOTER_PANE, meta.footer_pane);
    set_pane_option(tmux_bin, meta.agent_pane, OPT_HEIGHT, &height_str);
    set_pane_option(tmux_bin, meta.agent_pane, OPT_CWD, &cwd_str);
    set_pane_option(tmux_bin, meta.agent_pane, OPT_MONITOR_ARGV, &argv_json);
    set_or_unset_pane_option(tmux_bin, meta.agent_pane, OPT_WATCH_PID, pid_str.as_deref());
    set_or_unset_pane_option(tmux_bin, meta.agent_pane, OPT_SESSION_ID, session_id);
    set_or_unset_pane_option(tmux_bin, meta.agent_pane, OPT_MEMORY_ENABLED, memory_val);
    set_or_unset_pane_option(
        tmux_bin,
        meta.agent_pane,
        OPT_VAULT_DIR,
        vault_str.as_deref(),
    );

    // Back-pointer on footer_pane so toggling while focused on the footer closes it cleanly.
    set_pane_option(tmux_bin, meta.footer_pane, OPT_AGENT_PANE, meta.agent_pane);
}

pub(super) fn store_pane_env_sync(tmux_bin: &Path, pane_id: &str, sync: &AgentEnvSync) {
    if sync.is_empty() {
        unset_pane_option(tmux_bin, pane_id, OPT_ENV_SYNC);
        return;
    }
    let bounded = sync.budgeted_for_storage(MAX_PANE_ENV_SYNC_BYTES);
    if let Ok(json) = bounded.to_json_string() {
        set_pane_option(tmux_bin, pane_id, OPT_ENV_SYNC, &json);
    }
}

pub(super) fn query_pane_env_sync(tmux_bin: &Path, pane_id: &str) -> Option<AgentEnvSync> {
    let raw = query_pane_format(tmux_bin, pane_id, "#{@am_env_sync}")?;
    AgentEnvSync::from_json_str(&raw).filter(|sync| !sync.is_empty())
}

pub(super) fn clear_pane_toggle_metadata(tmux_bin: &Path, pane_id: &str) {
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
        OPT_ENV_SYNC,
    ] {
        unset_pane_option(tmux_bin, pane_id, opt);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TogglePaneState {
    pub pane_id: String,
    pub window_id: String,
    pub pane_height: u16,
    pub pane_pid: Option<u32>,
    pub agent_pane: Option<String>,
    pub footer_pane: Option<String>,
    pub stored_height: Option<u16>,
    pub watch_pid: Option<u32>,
}

pub(super) fn parse_toggle_pane_state(raw: &str) -> Option<TogglePaneState> {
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

pub(super) fn pane_exists_in_list(list_panes_stdout: &str, target_pane: &str) -> bool {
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

fn close_live_footer_if_present(tmux_bin: &Path, state: &TogglePaneState) -> bool {
    let Some(ref footer_pane) = state.footer_pane else {
        return false;
    };
    let panes = run_tmux_output(
        tmux_bin,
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
        run_tmux_quiet(tmux_bin, &["kill-pane", "-t", footer_pane]);
        unset_pane_option(tmux_bin, &state.pane_id, OPT_FOOTER_PANE);
        return true;
    }
    false
}

fn try_respawn_saved_footer(
    tmux_bin: &Path,
    monitor_bin: &Path,
    env: &ForwardedEnv,
    state: &TogglePaneState,
) -> Result<bool, String> {
    if !state.watch_pid.is_none_or(is_pid_alive) {
        return Ok(false);
    }
    let Some(argv_json) = query_pane_format(tmux_bin, &state.pane_id, "#{@am_monitor_argv}") else {
        return Ok(false);
    };
    let Ok(monitor_args) = serde_json::from_str::<Vec<String>>(&argv_json) else {
        return Ok(false);
    };
    if monitor_args.is_empty() {
        return Ok(false);
    }

    let cwd = query_pane_format(tmux_bin, &state.pane_id, "#{@am_cwd}")
        .or_else(|| query_pane_format(tmux_bin, &state.pane_id, "#{pane_current_path}"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    let target_height = state.stored_height.unwrap_or(DEFAULT_LOGS_FOOTER_HEIGHT);
    let height = clamp_footer_height(target_height, state.pane_height);
    let split_args = build_split_footer_args(
        &state.pane_id,
        height,
        &cwd,
        env,
        monitor_bin,
        &monitor_args,
    );
    let new_footer = run_tmux_output(tmux_bin, &split_args)?;
    set_pane_option(tmux_bin, &new_footer, "remain-on-exit", "off");
    set_pane_option(tmux_bin, &state.pane_id, OPT_FOOTER_PANE, &new_footer);
    set_pane_option(tmux_bin, &new_footer, OPT_AGENT_PANE, &state.pane_id);
    run_tmux_quiet(tmux_bin, &["select-pane", "-t", &state.pane_id]);
    Ok(true)
}

fn spawn_adhoc_footer(
    tmux_bin: &Path,
    monitor_bin: &Path,
    env: &ForwardedEnv,
    state: &TogglePaneState,
) -> Result<(), String> {
    let cwd = query_pane_format(tmux_bin, &state.pane_id, "#{pane_current_path}")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    let monitor_args = build_adhoc_monitor_args(&cwd, &state.pane_id, state.pane_pid);
    let height = clamp_footer_height(DEFAULT_LOGS_FOOTER_HEIGHT, state.pane_height);
    let split_args = build_split_footer_args(
        &state.pane_id,
        height,
        &cwd,
        env,
        monitor_bin,
        &monitor_args,
    );
    let new_footer = run_tmux_output(tmux_bin, &split_args)?;
    set_pane_option(tmux_bin, &new_footer, "remain-on-exit", "off");
    store_pane_toggle_metadata(
        tmux_bin,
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
    run_tmux_quiet(tmux_bin, &["select-pane", "-t", &state.pane_id]);
    Ok(())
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
            unset_pane_option(&tmux_bin, agent_pane, OPT_FOOTER_PANE);
            run_tmux_quiet(&tmux_bin, &["select-pane", "-t", agent_pane]);
            run_tmux_quiet(&tmux_bin, &["kill-pane", "-t", &state.pane_id]);
            return Ok(0);
        }
    }

    // Case 2: Focused on an agent pane with `@am_agent_pane == pane_id`.
    if state.agent_pane.as_deref() == Some(state.pane_id.as_str()) {
        if close_live_footer_if_present(&tmux_bin, &state) {
            return Ok(0);
        }
        if try_respawn_saved_footer(&tmux_bin, &monitor_bin, &env, &state)? {
            return Ok(0);
        }
        // Stale metadata (watched process exited or invalid saved argv): clear and fall through.
        clear_pane_toggle_metadata(&tmux_bin, &state.pane_id);
    }

    // Case 3: Ordinary pane — spawn an ad-hoc footer right below `pane_id`.
    spawn_adhoc_footer(&tmux_bin, &monitor_bin, &env, &state)?;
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
    let spec = DisplayPopupSpec {
        width: &opts.width,
        height: &opts.height,
        client: opts.client.as_deref(),
        cwd: &cwd,
        borderless: true,
        env: &env,
        monitor_bin: &monitor_bin,
        monitor_args: &monitor_args,
    };
    let args_borderless = build_display_popup_args(&spec);
    match run_tmux_output(&tmux_bin, &args_borderless) {
        Ok(_) => Ok(0),
        Err(first_err) => {
            // Older tmux (< 3.3) does not accept `-B`; retry with default popup border.
            if first_err.contains("unknown flag") || first_err.contains("usage:") {
                let bordered_spec = DisplayPopupSpec {
                    borderless: false,
                    ..spec
                };
                let args_bordered = build_display_popup_args(&bordered_spec);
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

/// Synchronizes the live agent session title into the tmux session option `@am_session_title`
/// (driving `set-titles-string` for Ghostty/terminal tabs) when changed. Best-effort no-op
/// outside tmux or when the stored title already matches.
pub fn sync_pane_session_title(pane_id: &str, title: Option<&str>) {
    let pane_id = pane_id.trim();
    if pane_id.is_empty() {
        return;
    }
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let Some(tmux_bin) = resolve_in_path("tmux", path_env.as_deref()) else {
        return;
    };
    let desired = title.and_then(|t| sanitize_terminal_title(t, MAX_TERMINAL_TITLE_CHARS));
    let Some(raw) = query_pane_format(&tmux_bin, pane_id, "#{session_id}|#{@am_session_title}")
    else {
        return;
    };
    let Some((session_id, current_raw)) = raw.split_once('|') else {
        return;
    };
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return;
    }
    let current = {
        let trimmed = current_raw.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    };
    if current == desired.as_deref() {
        return;
    }
    match desired.as_deref() {
        Some(clean) => {
            run_tmux_quiet(
                &tmux_bin,
                &["set-option", "-t", session_id, OPT_SESSION_TITLE, clean],
            );
        }
        None => {
            run_tmux_quiet(
                &tmux_bin,
                &["set-option", "-u", "-t", session_id, OPT_SESSION_TITLE],
            );
        }
    }
    run_tmux_quiet(&tmux_bin, &["refresh-client", "-S"]);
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
    set_pane_option(&tmux_bin, agent_pane, OPT_SESSION_ID, session_id);
    if let Some(argv_json) = query_pane_format(&tmux_bin, agent_pane, "#{@am_monitor_argv}") {
        if let Ok(saved) = serde_json::from_str::<Vec<String>>(&argv_json) {
            if !saved.is_empty() {
                let pinned = pin_monitor_argv_to_session(&saved, session_id);
                if let Ok(updated_json) = serde_json::to_string(&pinned) {
                    set_pane_option(&tmux_bin, agent_pane, OPT_MONITOR_ARGV, &updated_json);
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
        if agent_pane != pane_id || my_pane == Some(pane_id) {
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
