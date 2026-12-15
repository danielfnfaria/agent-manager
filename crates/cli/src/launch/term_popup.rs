//! Persistent floating shell terminal popup (`agent-manager tmux-term`).
//!
//! Backs `prefix + t` with a dedicated, session/pane-scoped tmux scratch session
//! (`am-term-s<sid>-p<pid>`) so hiding the popup (`prefix + t` or `prefix + d`) leaves
//! long-running commands (such as `terraform apply`) running uninterrupted in the
//! background, while `exit` / `Ctrl+d` ends the shell and closes the popup cleanly.
//!
//! When creating the scratch session, merges the host tmux session environment
//! (`show-environment -t <host_session>`) with any per-pane launch overlay
//! (`@am_env_sync` recorded by `in-place` / `-w` launches) so the popup shell always
//! inherits the active pane's exact profile (`ACTIVE_PROFILE`, `KUBECONFIG`,
//! `CLAUDE_CONFIG_DIR`, `GIT_SSH_COMMAND`, `AWS_*`, etc.).

use super::env::{
    AgentEnvSync, ForwardedEnv, apply_session_env_sync, build_env_exec_argv_with_unsets,
    query_tmux_env_map, resolve_in_path,
};
use super::tmux::{
    MAX_TMUX_CREATE_ENV_BYTES, build_session_option_args, ensure_popup_escape_binding,
    run_tmux_output, run_tmux_vec_quiet, sanitize_tmux_name,
};
use super::toggle::query_pane_env_sync;
use crate::cli::{TmuxTermDisarmEscape, TmuxTermOptions};
use monitor::tui::event_loop::is_pid_alive;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Name prefix shared by all persistent floating terminal scratch sessions.
pub const TERM_SCRATCH_PREFIX: &str = "am-term-";

/// Session option storing the armed double-Esc sequence token inside an `am-term-*` popup.
pub const OPT_TERM_ESC_ARMED: &str = "@am_term_esc_armed";

/// Returns `true` when `session_name` belongs to an `agent-manager tmux-term` scratch session.
pub fn is_term_scratch_session(session_name: &str) -> bool {
    session_name.starts_with(TERM_SCRATCH_PREFIX)
}

/// Builds a deterministic, tmux-safe scratch session name scoped to `(host_session_id, target_pane_id)`.
///
/// Examples:
/// - `("$49", "%107")` -> `"am-term-s49-p107"`
/// - `("$0", "%5")` -> `"am-term-s0-p5"`
pub fn term_scratch_session_name(host_session_id: &str, target_pane_id: &str) -> String {
    let sid = sanitize_tmux_name(host_session_id.trim().trim_start_matches('$'));
    let pid = sanitize_tmux_name(target_pane_id.trim().trim_start_matches('%'));
    format!("{TERM_SCRATCH_PREFIX}s{sid}-p{pid}")
}

/// Extracts the tmux server socket path from a `$TMUX` environment variable value
/// (`<socket_path>,<server_pid>,<session_idx>`).
pub fn parse_tmux_socket_path(tmux_env: Option<&str>) -> Option<String> {
    let raw = tmux_env?.trim();
    let socket = raw.split(',').next()?.trim();
    (!socket.is_empty()).then(|| socket.to_owned())
}

/// Formats the popup border title showing the working directory basename, optional active
/// profile badge, and `Esc Esc` hide hint so users know single `Esc` stays in vim/TUI apps
/// while double-`Esc` hides the popup without killing running commands.
pub fn format_term_popup_title(cwd: &Path, active_profile: Option<&str>) -> String {
    let dir_name = cwd
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("term");
    match active_profile.map(str::trim).filter(|s| !s.is_empty()) {
        Some(profile) => format!(" {dir_name} ({profile}) · Esc Esc hide "),
        None => format!(" {dir_name} · Esc Esc hide "),
    }
}

/// Builds the tmux `show-option` arguments to read the armed double-Esc sequence token
/// on `session_name` (exact session target `=<session_name>:`).
pub fn build_term_esc_query_args(session_name: &str, socket_path: Option<&str>) -> Vec<String> {
    let mut args = Vec::with_capacity(8);
    if let Some(sock) = socket_path.filter(|s| !s.trim().is_empty()) {
        args.push("-S".to_owned());
        args.push(sock.to_owned());
    }
    args.extend([
        "show-option".to_owned(),
        "-t".to_owned(),
        format!("={session_name}:"),
        "-qv".to_owned(),
        OPT_TERM_ESC_ARMED.to_owned(),
    ]);
    args
}

/// Builds the tmux `set-option -u` arguments to disarm the double-Esc state on `session_name`.
pub fn build_term_esc_clear_args(session_name: &str, socket_path: Option<&str>) -> Vec<String> {
    let mut args = Vec::with_capacity(8);
    if let Some(sock) = socket_path.filter(|s| !s.trim().is_empty()) {
        args.push("-S".to_owned());
        args.push(sock.to_owned());
    }
    args.extend([
        "set-option".to_owned(),
        "-t".to_owned(),
        format!("={session_name}:"),
        "-u".to_owned(),
        OPT_TERM_ESC_ARMED.to_owned(),
    ]);
    args
}

/// Inputs for [`build_term_scratch_create_args`].
pub struct TermScratchCreateSpec<'a> {
    pub scratch_name: &'a str,
    pub cwd: &'a Path,
    pub shell_bin: &'a Path,
    pub env_sync: &'a AgentEnvSync,
}

/// Builds the tmux `new-session -d` arguments that create a persistent scratch terminal
/// session inheriting `spec.env_sync` over the tmux server's global environment.
pub fn build_term_scratch_create_args(spec: &TermScratchCreateSpec<'_>) -> Vec<String> {
    let mut args = vec![
        "new-session".to_owned(),
        "-d".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{session_id}".to_owned(),
        "-s".to_owned(),
        spec.scratch_name.to_owned(),
        "-c".to_owned(),
        spec.cwd.to_string_lossy().into_owned(),
    ];
    let empty_forwarded = ForwardedEnv::default();
    let (sets, unsets) = spec
        .env_sync
        .budgeted_pane_overrides(&empty_forwarded, MAX_TMUX_CREATE_ENV_BYTES);
    for (key, val) in sets {
        args.push("-e".to_owned());
        args.push(format!("{key}={val}"));
    }
    args.push("--".to_owned());
    args.extend(build_env_exec_argv_with_unsets(
        spec.shell_bin,
        &[],
        &unsets,
    ));
    args
}

/// Builds session-scoped `set-option` commands for a newly created scratch terminal session:
/// hides the nested status bar, enables mouse scroll, and ensures `exit`/`Ctrl+d` closes
/// the popup cleanly instead of switching the popup client to another tmux session.
pub fn build_term_scratch_option_commands(scratch_session_id: &str) -> Vec<Vec<String>> {
    vec![
        build_session_option_args(scratch_session_id, "status", "off"),
        build_session_option_args(scratch_session_id, "mouse", "on"),
        build_session_option_args(scratch_session_id, "detach-on-destroy", "on"),
        build_session_option_args(scratch_session_id, "remain-on-exit", "off"),
    ]
}

/// Inputs for [`build_term_popup_attach_args`].
pub struct TermPopupAttachSpec<'a> {
    pub width: &'a str,
    pub height: &'a str,
    pub client: Option<&'a str>,
    pub title: &'a str,
    pub cwd: &'a Path,
    pub tmux_bin: &'a Path,
    pub socket_path: Option<&'a str>,
    pub scratch_name: &'a str,
}

/// Builds the tmux `display-popup -E` arguments that attach to `spec.scratch_name` inside
/// the popup with `TMUX` unset so nested attachment works cleanly on the same tmux server.
pub fn build_term_popup_attach_args(spec: &TermPopupAttachSpec<'_>) -> Vec<String> {
    let mut args = vec!["display-popup".to_owned(), "-E".to_owned()];
    if let Some(c) = spec.client.filter(|s| !s.trim().is_empty()) {
        args.push("-c".to_owned());
        args.push(c.to_owned());
    }
    args.push("-w".to_owned());
    args.push(spec.width.to_owned());
    args.push("-h".to_owned());
    args.push(spec.height.to_owned());
    args.push("-T".to_owned());
    args.push(spec.title.to_owned());
    args.push("-d".to_owned());
    args.push(spec.cwd.to_string_lossy().into_owned());
    args.push("--".to_owned());
    args.push("/usr/bin/env".to_owned());
    args.push("-u".to_owned());
    args.push("TMUX".to_owned());
    args.push(spec.tmux_bin.to_string_lossy().into_owned());
    if let Some(sock) = spec.socket_path.filter(|s| !s.trim().is_empty()) {
        args.push("-S".to_owned());
        args.push(sock.to_owned());
    }
    args.push("attach-session".to_owned());
    args.push("-t".to_owned());
    args.push(format!("={}", spec.scratch_name));
    args
}

/// Builds the tmux `detach-client` arguments used when `tmux-term` is triggered from inside
/// an already-open scratch terminal popup (toggling the popup closed while jobs keep running).
pub fn build_detach_client_args(client: Option<&str>, scratch_session_id: &str) -> Vec<String> {
    let mut args = vec!["detach-client".to_owned()];
    if let Some(c) = client.filter(|s| !s.trim().is_empty()) {
        args.push("-t".to_owned());
        args.push(c.to_owned());
    } else if !scratch_session_id.trim().is_empty() {
        args.push("-s".to_owned());
        args.push(scratch_session_id.to_owned());
    }
    args
}

/// Parsed tmux metadata for the pane invoking `agent-manager tmux-term`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermPaneContext {
    pub session_id: String,
    pub session_name: String,
    pub pane_id: String,
    pub pane_current_path: Option<PathBuf>,
    pub agent_pane: Option<String>,
    pub watch_pid: Option<u32>,
    pub stored_cwd: Option<PathBuf>,
}

/// Parses the pipe-delimited `display-message` output for `tmux-term`:
/// `#{session_id}|#{session_name}|#{pane_id}|#{pane_current_path}|#{@am_agent_pane}|#{@am_watch_pid}|#{@am_cwd}`.
pub fn parse_term_pane_context(raw: &str) -> Option<TermPaneContext> {
    let mut parts = raw.split('|');
    let session_id = parts.next()?.trim();
    let session_name = parts.next()?.trim();
    let pane_id = parts.next()?.trim();
    if session_id.is_empty() || pane_id.is_empty() {
        return None;
    }
    let non_empty = |s: &str| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    let pane_current_path = non_empty(parts.next().unwrap_or("")).map(PathBuf::from);
    let agent_pane = non_empty(parts.next().unwrap_or(""));
    let watch_pid = parts.next().unwrap_or("").trim().parse::<u32>().ok();
    let stored_cwd = non_empty(parts.next().unwrap_or("")).map(PathBuf::from);
    Some(TermPaneContext {
        session_id: session_id.to_owned(),
        session_name: session_name.to_owned(),
        pane_id: pane_id.to_owned(),
        pane_current_path,
        agent_pane,
        watch_pid,
        stored_cwd,
    })
}

fn query_term_pane_context(
    tmux_bin: &Path,
    pane_id: Option<&str>,
) -> Result<TermPaneContext, String> {
    let fmt = "#{session_id}|#{session_name}|#{pane_id}|#{pane_current_path}|#{@am_agent_pane}|#{@am_watch_pid}|#{@am_cwd}";
    let explicit = pane_id.map(str::trim).filter(|s| !s.is_empty());
    let env_pane = std::env::var("TMUX_PANE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let query_target = |target: Option<&str>| {
        let mut args = vec!["display-message".to_owned(), "-p".to_owned()];
        if let Some(t) = target {
            args.push("-t".to_owned());
            args.push(t.to_owned());
        }
        args.push(fmt.to_owned());
        run_tmux_output(tmux_bin, &args)
    };

    let raw = if let Some(p) = explicit {
        query_target(Some(p))?
    } else if let Some(p) = env_pane.as_deref() {
        query_target(Some(p)).or_else(|_| query_target(None))?
    } else {
        query_target(None)?
    };
    parse_term_pane_context(&raw)
        .ok_or_else(|| format!("unexpected tmux pane context for tmux-term: {raw:?}"))
}

fn resolve_default_shell(tmux_bin: &Path) -> PathBuf {
    let from_tmux = run_tmux_output(
        tmux_bin,
        &[
            "show-options".to_owned(),
            "-gv".to_owned(),
            "default-shell".to_owned(),
        ],
    )
    .ok()
    .filter(|s| !s.is_empty());
    if let Some(shell) = from_tmux {
        return PathBuf::from(shell);
    }
    if let Ok(shell) = std::env::var("SHELL") {
        let trimmed = shell.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from("/bin/sh")
}

pub(super) fn resolve_socket_path(tmux_bin: &Path) -> Option<String> {
    let from_env = std::env::var("TMUX").ok();
    parse_tmux_socket_path(from_env.as_deref()).or_else(|| {
        run_tmux_output(
            tmux_bin,
            &[
                "display-message".to_owned(),
                "-p".to_owned(),
                "#{socket_path}".to_owned(),
            ],
        )
        .ok()
        .filter(|s| !s.is_empty())
    })
}

fn has_exact_session(tmux_bin: &Path, session_name: &str) -> bool {
    Command::new(tmux_bin)
        .args(["has-session", "-t", &format!("={session_name}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn ensure_scratch_session(
    tmux_bin: &Path,
    scratch_name: &str,
    cwd: &Path,
    merged_sync: &AgentEnvSync,
) -> Result<(), String> {
    if has_exact_session(tmux_bin, scratch_name) {
        return Ok(());
    }
    let shell_bin = resolve_default_shell(tmux_bin);
    let create_args = build_term_scratch_create_args(&TermScratchCreateSpec {
        scratch_name,
        cwd,
        shell_bin: &shell_bin,
        env_sync: merged_sync,
    });
    let scratch_session_id = match run_tmux_output(tmux_bin, &create_args) {
        Ok(id) if !id.is_empty() => id,
        Ok(_) => scratch_name.to_owned(),
        Err(err) => {
            // Handle benign race if the scratch session was created concurrently.
            if has_exact_session(tmux_bin, scratch_name) {
                return Ok(());
            }
            return Err(err);
        }
    };
    apply_session_env_sync(tmux_bin, &scratch_session_id, merged_sync);
    for cmd in build_term_scratch_option_commands(&scratch_session_id) {
        run_tmux_vec_quiet(tmux_bin, &cmd);
    }
    Ok(())
}

fn run_term_disarm_escape(tmux_bin: &Path, disarm: &TmuxTermDisarmEscape) -> Result<u8, String> {
    if !is_term_scratch_session(&disarm.session_name) {
        return Ok(0);
    }
    if disarm.delay_ms > 0 {
        std::thread::sleep(Duration::from_millis(disarm.delay_ms));
    }
    let query_args = build_term_esc_query_args(&disarm.session_name, disarm.socket_path.as_deref());
    let Ok(current) = run_tmux_output(tmux_bin, &query_args) else {
        // Scratch session may already have exited; stay silent so tmux never opens an error banner.
        return Ok(0);
    };
    if current.trim() == disarm.seq.trim() {
        let clear_args =
            build_term_esc_clear_args(&disarm.session_name, disarm.socket_path.as_deref());
        run_tmux_vec_quiet(tmux_bin, &clear_args);
    }
    Ok(0)
}

/// Executes `agent-manager tmux-term`:
/// - With `--disarm-escape <SESSION> <SEQ>`, waits for the double-Esc window and disarms
///   `@am_term_esc_armed` if no newer `Esc` arrived.
/// - When invoked from inside an `am-term-*` scratch popup session, detaches the popup client
///   so running commands stay alive in the background.
/// - Otherwise ensures a persistent scratch tmux session scoped to the active pane/session
///   (inheriting the host session environment + any `@am_env_sync` per-pane launch overlay)
///   and attaches to it inside a floating `display-popup -E`.
pub fn run_tmux_term(opts: &TmuxTermOptions) -> Result<u8, String> {
    let path_env: Option<OsString> = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref()).ok_or_else(|| {
        "tmux not found in PATH; `agent-manager tmux-term` requires tmux".to_owned()
    })?;

    if let Some(ref disarm) = opts.disarm_escape {
        return run_term_disarm_escape(&tmux_bin, disarm);
    }

    let ctx = query_term_pane_context(&tmux_bin, opts.pane_id.as_deref())?;

    // Toggle off when triggered from inside the floating terminal popup itself:
    // clear any armed double-Esc state and detach without terminating running commands.
    if is_term_scratch_session(&ctx.session_name) {
        let clear_args = build_term_esc_clear_args(&ctx.session_name, None);
        run_tmux_vec_quiet(&tmux_bin, &clear_args);
        let detach_args = build_detach_client_args(opts.client.as_deref(), &ctx.session_id);
        run_tmux_output(&tmux_bin, &detach_args)?;
        return Ok(0);
    }

    // If invoked from a paired footer monitor pane, resolve to its agent pane so both
    // share the same persistent scratch terminal and launch profile environment.
    let target = if let Some(ref agent_pane) = ctx.agent_pane {
        if agent_pane != &ctx.pane_id {
            query_term_pane_context(&tmux_bin, Some(agent_pane)).unwrap_or(ctx)
        } else {
            ctx
        }
    } else {
        ctx
    };

    let is_live_launched = target.agent_pane.as_deref() == Some(target.pane_id.as_str())
        && target.watch_pid.is_none_or(is_pid_alive);
    let cwd = opts
        .cwd
        .clone()
        .or_else(|| {
            is_live_launched
                .then_some(())
                .and(target.stored_cwd.clone())
        })
        .or_else(|| target.pane_current_path.clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));

    let global_env = query_tmux_env_map(&tmux_bin, None);
    let host_session_env = query_tmux_env_map(&tmux_bin, Some(&target.session_id));
    let pane_overlay = if is_live_launched {
        query_pane_env_sync(&tmux_bin, &target.pane_id)
    } else {
        None
    };

    let scratch_name = term_scratch_session_name(&target.session_id, &target.pane_id);
    if !has_exact_session(&tmux_bin, &scratch_name) {
        let merged_sync =
            AgentEnvSync::merge_session_and_pane(&host_session_env, pane_overlay.as_ref());
        ensure_scratch_session(&tmux_bin, &scratch_name, &cwd, &merged_sync)?;
    }

    let monitor_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-manager"));
    ensure_popup_escape_binding(&tmux_bin, &monitor_bin);
    let clear_args = build_term_esc_clear_args(&scratch_name, None);
    run_tmux_vec_quiet(&tmux_bin, &clear_args);

    let active_profile = AgentEnvSync::resolve_effective_var(
        "ACTIVE_PROFILE",
        &global_env,
        &host_session_env,
        pane_overlay.as_ref(),
    );
    let title = format_term_popup_title(&cwd, active_profile.as_deref());
    let socket_path = resolve_socket_path(&tmux_bin);

    let popup_args = build_term_popup_attach_args(&TermPopupAttachSpec {
        width: &opts.width,
        height: &opts.height,
        client: opts.client.as_deref(),
        title: &title,
        cwd: &cwd,
        tmux_bin: &tmux_bin,
        socket_path: socket_path.as_deref(),
        scratch_name: &scratch_name,
    });
    let status = Command::new(&tmux_bin)
        .args(&popup_args)
        .status()
        .map_err(|e| format!("failed to open tmux terminal popup: {e}"))?;
    if !status.success() {
        return Err(format!("tmux display-popup failed with status {status}"));
    }
    Ok(0)
}
