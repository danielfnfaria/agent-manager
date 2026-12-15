//! Tmux orchestration for `agent-manager launch <claude|agy|opencode>`.
//!
//! Launches the target CLI agent inside tmux with a compact footer split running
//! `agent-manager` attached to that specific session. Strictly read-only on disk;
//! skips duplicate MCP injection when `agent-memory` is already installed in the
//! agent's user config (via `agent-manager install memory`).

mod correlation;
mod env;
mod open_md;
mod term_popup;
mod tmux;
mod tmux_config;
mod toggle;

#[cfg(test)]
mod tests;

pub use correlation::{
    CorrelationPlan, DEFAULT_BOXES_FOOTER_HEIGHT, DEFAULT_LOGS_FOOTER_HEIGHT, MAX_EXCLUDE_SESSIONS,
    MemoryInjectionMode, MemoryInjectionRequest, MemoryLaunchInjection, SessionBinding,
    adapt_monitor_args_for_popup, apply_memory_launch_injection, build_adhoc_monitor_args,
    build_adhoc_popup_monitor_args, build_monitor_args, build_monitor_args_with_root,
    clamp_footer_height, compute_initial_height, format_uuid_v4, generate_uuid_v4, is_uuid,
    plan_correlation,
};
pub use env::{
    AgentEnvSync, ForwardedEnv, MAX_PANE_ENV_SYNC_BYTES, TmuxEnvEntry, build_env_exec_argv,
    build_env_exec_argv_with_unsets, build_session_env_commands, format_redacted_tmux_preview,
    is_sensitive_env_key, is_tmux_managed_env_key, parse_tmux_show_environment,
    resolve_effective_tmux_env, resolve_in_path,
};
pub use open_md::{
    MD_POPUP_SESSION_PREFIX, MarkdownTarget, MdPopupSpec, build_md_popup_args,
    build_md_session_create_args, build_missing_glow_message_args, has_markdown_extension,
    md_popup_session_name, percent_decode, resolve_glow_in, resolve_markdown_target, run_tmux_open,
};
pub use term_popup::{
    OPT_TERM_ESC_ARMED, TERM_SCRATCH_PREFIX, TermPaneContext, TermPopupAttachSpec,
    TermScratchCreateSpec, build_detach_client_args, build_term_esc_clear_args,
    build_term_esc_query_args, build_term_popup_attach_args, build_term_scratch_create_args,
    build_term_scratch_option_commands, format_term_popup_title, is_term_scratch_session,
    parse_term_pane_context, parse_tmux_socket_path, run_tmux_term, term_scratch_session_name,
};
pub use tmux::{
    DEFAULT_POPUP_KEY, DEFAULT_STATUS_INTERVAL_SECS, DEFAULT_STATUS_KEY, DEFAULT_TERM_KEY,
    DEFAULT_TERM_POPUP_HEIGHT, DEFAULT_TERM_POPUP_WIDTH, DEFAULT_TOGGLE_KEY, DisplayPopupSpec,
    NewSessionSpec, NewWindowSpec, build_dedicated_status_bar_commands,
    build_dedicated_status_left, build_dedicated_status_right, build_display_popup_args,
    build_embedded_status_widget, build_hide_status_args, build_new_session_args,
    build_new_window_args, build_popup_bind_args, build_popup_escape_bind_args,
    build_session_option_args, build_set_status_args, build_shortcut_hints,
    build_split_footer_args, build_status_bind_args, build_status_interval_args,
    build_status_right_args, build_status_right_length_args, build_status_widget,
    build_term_bind_args, build_terminal_title_string, build_toggle_bind_args, effective_popup_key,
    effective_status_key, effective_term_key, effective_toggle_key, extended_shift_key_aliases,
    fixed_height_resize_hook, format_tmux_prefix_hint, launch_fallback_title, merge_status_right,
    sanitize_terminal_title, sanitize_tmux_name, should_bind_default_key,
    should_bind_default_popup_escape, should_bind_default_popup_key,
    should_bind_default_status_key, should_bind_default_term_key,
};
pub use tmux_config::{
    DEFAULT_TMUX_CONF_TEMPLATE, TmuxConfigSource, TmuxTemplateContext, escape_tmux_double_quoted,
    escape_tmux_single_quoted_token, load_tmux_conf_template, render_tmux_conf_template,
    resolve_user_tmux_conf_path, should_bind_default_md_key, should_enable_hyperlinks,
};
#[cfg(test)]
pub(crate) use toggle::parse_pane_memory_flag;
pub(crate) use toggle::query_pane_status_context;
pub use toggle::{
    SiblingPaneClaims, parse_sibling_pane_claims, pin_monitor_argv_to_session, pin_pane_session_id,
    query_sibling_pane_claims, run_tmux_popup, run_tmux_toggle, sync_pane_session_title,
};

use crate::cli::{LaunchAgent, LaunchOptions};
use correlation::to_install_agent;
use env::{apply_session_env_sync, format_shell_preview, query_effective_tmux_env};
use monitor::discovery::{default_claude_root, snapshot_session_ids_sources};
use monitor::nodes_codex::default_codex_root;
use monitor::opencode::default_opencode_root;
use monitor::tui::config::config_from_environment;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tmux::{
    configure_session_status_bar, default_session_name, default_window_name,
    install_launch_keybindings, query_pane_session_id, run_tmux_output, run_tmux_quiet,
    set_pane_option,
};
use toggle::{
    PaneToggleMetadata, clear_pane_toggle_metadata, store_pane_env_sync, store_pane_toggle_metadata,
};

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

struct LaunchBinaries {
    tmux_bin: PathBuf,
    agent_bin: PathBuf,
    monitor_bin: PathBuf,
}

fn resolve_launch_binaries(opts: &LaunchOptions) -> Result<LaunchBinaries, String> {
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
    Ok(LaunchBinaries {
        tmux_bin,
        agent_bin,
        monitor_bin,
    })
}

struct PreparedLaunch {
    bins: LaunchBinaries,
    env: ForwardedEnv,
    env_sync: AgentEnvSync,
    plan: CorrelationPlan,
    short_id: String,
    memory_mode: MemoryInjectionMode,
    extra_agent_env: Vec<(String, String)>,
    vault_dir: Option<PathBuf>,
    monitor_root: Option<PathBuf>,
    inside_tmux: bool,
    term_size: (u16, u16),
}

fn collect_excluded_snapshot_ids(
    opts: &LaunchOptions,
    home: Option<&Path>,
    xdg_data_home: Option<&str>,
    claude_config_dir: Option<&Path>,
    codex_home: Option<&Path>,
) -> Vec<String> {
    let claude_root = default_claude_root(home, claude_config_dir);
    let agy_root = home.map(|h| h.join(".gemini").join("antigravity-cli"));
    let opencode_root = default_opencode_root(xdg_data_home, home);
    let codex_root = default_codex_root(home, codex_home);

    let snapshot_ids = snapshot_session_ids_sources(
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
    if sibling_claims.claimed_sessions.is_empty() {
        return snapshot_ids;
    }
    let mut merged: Vec<String> = sibling_claims.claimed_sessions.into_iter().collect();
    merged.sort();
    for id in snapshot_ids {
        if !merged.contains(&id) {
            merged.push(id);
        }
    }
    merged
}

fn prepare_launch(opts: &LaunchOptions) -> Result<PreparedLaunch, String> {
    let bins = resolve_launch_binaries(opts)?;
    let env = ForwardedEnv::from_current_env();

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let xdg_config_path = xdg_config_home
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    let claude_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let cfg = config_from_environment(xdg_config_home.as_deref(), home.as_deref());
    let already_installed = memory::is_agent_memory_installed_with_claude_dir(
        to_install_agent(opts.agent),
        home.as_deref(),
        xdg_config_path.as_deref(),
        claude_config_dir.as_deref(),
    );
    let memory_enabled = opts
        .memory
        .unwrap_or(cfg.memory.enabled_by_default || already_installed);
    let vault_dir = opts.vault.clone().or(cfg.memory.vault_dir);
    let monitor_root = match opts.agent {
        LaunchAgent::Claude => claude_config_dir.clone(),
        LaunchAgent::Codex => codex_home.clone(),
        LaunchAgent::Antigravity | LaunchAgent::OpenCode => None,
    };

    let snapshot_ids = collect_excluded_snapshot_ids(
        opts,
        home.as_deref(),
        xdg_data_home.as_deref(),
        claude_config_dir.as_deref(),
        codex_home.as_deref(),
    );
    let now_ms = now_epoch_ms();
    let uuid = generate_uuid_v4()
        .map_err(|e| format!("failed to generate session UUID from /dev/urandom: {e}"))?;
    let short_id = uuid.get(..8).unwrap_or("launch").to_owned();
    let mut plan = plan_correlation(opts.agent, &opts.agent_args, now_ms, &snapshot_ids, || {
        uuid.clone()
    });

    let existing_opencode_env = std::env::var("OPENCODE_CONFIG_CONTENT").ok();
    let memory_injection = apply_memory_launch_injection(&MemoryInjectionRequest {
        agent: opts.agent,
        base_agent_args: &plan.agent_args,
        memory_enabled,
        already_installed,
        monitor_bin: &bins.monitor_bin,
        project_dir: &opts.current_dir,
        vault_dir: vault_dir.as_deref(),
        existing_opencode_env: existing_opencode_env.as_deref(),
    });
    if !opts.dry_run && memory_injection.mode == MemoryInjectionMode::MissingGlobalInstall {
        eprintln!(
            "warning: Antigravity memory MCP is not installed; run `agent-manager install memory --agent agy` to configure it"
        );
    }
    plan.agent_args = memory_injection.agent_args;

    let inside_tmux = std::env::var("TMUX")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let caller_env: BTreeMap<String, String> = std::env::vars().collect();
    let tmux_env = query_effective_tmux_env(&bins.tmux_bin, inside_tmux);
    let env_sync = AgentEnvSync::compute(
        &caller_env,
        tmux_env.as_ref(),
        &memory_injection.extra_agent_env,
    );
    let term_size = crossterm::terminal::size().unwrap_or((120, 40));

    Ok(PreparedLaunch {
        bins,
        env,
        env_sync,
        plan,
        short_id,
        memory_mode: memory_injection.mode,
        extra_agent_env: memory_injection.extra_agent_env,
        vault_dir,
        monitor_root,
        inside_tmux,
        term_size,
    })
}

fn print_dry_run_header(opts: &LaunchOptions, prep: &PreparedLaunch, initial_height: u16) {
    let mode = if !prep.inside_tmux {
        "outside-tmux (new-session + attach)"
    } else if opts.new_window {
        "inside-tmux (new-window)"
    } else {
        "inside-tmux (in-place split + exec)"
    };
    println!("mode: {mode}");
    println!("agent: {}", prep.bins.agent_bin.display());
    println!("monitor: {}", prep.bins.monitor_bin.display());
    println!("cwd: {}", opts.current_dir.display());
    let vault_display = prep
        .vault_dir
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| memory::default_vault_dir().display().to_string());
    match prep.memory_mode {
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
    for (key, val) in &prep.extra_agent_env {
        println!("agent_env: {key}={val}");
    }
    println!(
        "initial_height: {initial_height} (auto_resize={})",
        opts.auto_resize
    );
    println!("binding: {:?}", prep.plan.binding);
    if !prep.env_sync.is_empty() {
        let set_keys: Vec<&str> = prep
            .env_sync
            .set_vars
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        println!(
            "env_sync: set=[{}] unset=[{}]",
            set_keys.join(", "),
            prep.env_sync.unset_vars.join(", ")
        );
    }
}

fn print_dry_run_status_and_keys(
    opts: &LaunchOptions,
    prep: &PreparedLaunch,
    initial_height: u16,
    monitor_args: &[String],
) {
    let tmux_bin = &prep.bins.tmux_bin;
    let monitor_bin = &prep.bins.monitor_bin;
    if opts.tmux_status {
        let set_status = build_set_status_args("<session_id>", true);
        println!(
            "tmux status: {}",
            format_shell_preview(tmux_bin, &set_status)
        );
        let interval = build_status_interval_args("<session_id>", DEFAULT_STATUS_INTERVAL_SECS);
        if !prep.inside_tmux {
            let status_left = build_session_option_args(
                "<session_id>",
                "status-left",
                &build_dedicated_status_left(opts),
            );
            let right_val = build_dedicated_status_right(monitor_bin, opts, "^b");
            let status_right = build_status_right_args("<session_id>", &right_val);
            println!(
                "tmux status widget: {} && {} && {}",
                format_shell_preview(tmux_bin, &interval),
                format_shell_preview(tmux_bin, &status_left),
                format_shell_preview(tmux_bin, &status_right)
            );
        } else {
            let widget = build_embedded_status_widget(monitor_bin);
            let status_right = build_status_right_args("<session_id>", &widget);
            println!(
                "tmux status widget: {} && {}",
                format_shell_preview(tmux_bin, &interval),
                format_shell_preview(tmux_bin, &status_right)
            );
        }
    } else if !prep.inside_tmux {
        let hide_status = build_hide_status_args("<session_id>");
        println!(
            "tmux status: {}",
            format_shell_preview(tmux_bin, &hide_status)
        );
    }
    let split = build_split_footer_args(
        "<agent_pane>",
        initial_height,
        &opts.current_dir,
        &prep.env,
        monitor_bin,
        monitor_args,
    );
    println!("tmux footer: {}", format_shell_preview(tmux_bin, &split));
    if opts.no_toggle_key {
        println!("toggle_key: disabled");
    } else {
        let key = effective_toggle_key(opts);
        let bind = build_toggle_bind_args(key, monitor_bin);
        println!(
            "toggle_key: prefix + {key} ({})",
            format_shell_preview(tmux_bin, &bind)
        );
    }
    if opts.no_popup_key {
        println!("popup_key: disabled");
    } else {
        let key = effective_popup_key(opts);
        let bind = build_popup_bind_args(key, monitor_bin);
        println!(
            "popup_key: prefix + {key} ({})",
            format_shell_preview(tmux_bin, &bind)
        );
    }
    if opts.no_term_key {
        println!("term_key: disabled");
    } else {
        let key = effective_term_key(opts);
        let bind = build_term_bind_args(key, monitor_bin);
        println!(
            "term_key: prefix + {key} ({})",
            format_shell_preview(tmux_bin, &bind)
        );
    }
    if opts.no_status_key {
        println!("status_key: disabled");
    } else {
        let key = effective_status_key(opts);
        let bind = build_status_bind_args(key);
        println!(
            "status_key: prefix + {key} ({})",
            format_shell_preview(tmux_bin, &bind)
        );
    }
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let (cfg_source, _) = load_tmux_conf_template(xdg.as_deref(), home.as_deref());
    println!("tmux config: {}", cfg_source.display_label());
    println!(
        "md_open: Ctrl+Click / copy-mode-vi o ({} tmux-open)",
        monitor_bin.display()
    );
}

fn print_dry_run_plan(opts: &LaunchOptions, prep: &PreparedLaunch) {
    let initial_height = compute_initial_height(opts, prep.term_size.1);
    let session_name = default_session_name(opts, &prep.short_id);
    let window_name = default_window_name(opts);
    let monitor_args = build_monitor_args_with_root(
        opts,
        &prep.plan.binding,
        None,
        Some("<agent_pane>"),
        prep.monitor_root.as_deref(),
    );

    print_dry_run_header(opts, prep, initial_height);
    if !prep.inside_tmux {
        let create = build_new_session_args(&NewSessionSpec {
            session_name: &session_name,
            window_name: &window_name,
            cwd: &opts.current_dir,
            size: prep.term_size,
            env: &prep.env,
            env_sync: &prep.env_sync,
            extra_agent_env: &prep.extra_agent_env,
            agent_bin: &prep.bins.agent_bin,
            agent_args: &prep.plan.agent_args,
        });
        println!(
            "tmux create: {}",
            format_redacted_tmux_preview(&prep.bins.tmux_bin, &create)
        );
    } else if opts.new_window {
        let create = build_new_window_args(&NewWindowSpec {
            window_name: &window_name,
            cwd: &opts.current_dir,
            env: &prep.env,
            env_sync: &prep.env_sync,
            extra_agent_env: &prep.extra_agent_env,
            agent_bin: &prep.bins.agent_bin,
            agent_args: &prep.plan.agent_args,
        });
        println!(
            "tmux create: {}",
            format_redacted_tmux_preview(&prep.bins.tmux_bin, &create)
        );
    } else {
        println!(
            "agent exec: {}",
            format_shell_preview(&prep.bins.agent_bin, &prep.plan.agent_args)
        );
    }
    print_dry_run_status_and_keys(opts, prep, initial_height, &monitor_args);
}

/// Executes `agent-manager launch`.
pub fn run(opts: &LaunchOptions) -> Result<u8, String> {
    let prep = prepare_launch(opts)?;
    if opts.dry_run {
        print_dry_run_plan(opts, &prep);
        return Ok(0);
    }

    let effective_memory_enabled = matches!(
        prep.memory_mode,
        MemoryInjectionMode::InstalledGlobal | MemoryInjectionMode::Ephemeral
    );
    let ctx = LaunchContext {
        tmux_bin: &prep.bins.tmux_bin,
        agent_bin: &prep.bins.agent_bin,
        monitor_bin: &prep.bins.monitor_bin,
        opts,
        plan: &prep.plan,
        env: &prep.env,
        env_sync: &prep.env_sync,
        extra_agent_env: &prep.extra_agent_env,
        memory_enabled: effective_memory_enabled,
        vault_dir: prep.vault_dir.as_deref(),
        monitor_root: prep.monitor_root.as_deref(),
    };

    if prep.inside_tmux && opts.new_window {
        return run_new_window(&ctx, prep.term_size.1);
    }
    if prep.inside_tmux {
        return run_in_place(&ctx, prep.term_size.1);
    }
    run_new_session(&ctx, &prep.short_id, prep.term_size)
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
    monitor_root: Option<&'a Path>,
}

fn check_immediate_agent_exit(
    tmux_bin: &Path,
    agent_display: &str,
    agent_pane: &str,
    footer_pane: &str,
) -> Result<(), String> {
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
    if dead_check != "1" {
        return Ok(());
    }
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
    run_tmux_quiet(tmux_bin, &["kill-pane", "-t", footer_pane]);
    run_tmux_quiet(tmux_bin, &["kill-pane", "-t", agent_pane]);
    let snippet = captured.trim();
    Err(if snippet.is_empty() {
        format!("{agent_display} exited immediately after launch")
    } else {
        format!("{agent_display} exited immediately after launch:\n{snippet}")
    })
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
    set_pane_option(tmux_bin, agent_pane, "remain-on-exit", "on");

    let monitor_args = build_monitor_args_with_root(
        opts,
        &ctx.plan.binding,
        agent_pid,
        Some(agent_pane),
        ctx.monitor_root,
    );
    let split_args = build_split_footer_args(
        agent_pane,
        initial_height,
        &opts.current_dir,
        ctx.env,
        ctx.monitor_bin,
        &monitor_args,
    );
    let footer_pane = run_tmux_output(tmux_bin, &split_args)?;
    check_immediate_agent_exit(
        tmux_bin,
        opts.agent.display_name(),
        agent_pane,
        &footer_pane,
    )?;

    // Explicitly turn remain-on-exit off on both panes (overrides any global ~/.tmux.conf setting).
    // Agent exit teardown relies strictly on `--watch-pid` (never tmux `pane-exited` hooks,
    // which tmux 3.5 dispatches on the newly focused pane when unrelated panes/windows close).
    set_pane_option(tmux_bin, agent_pane, "remain-on-exit", "off");
    set_pane_option(tmux_bin, &footer_pane, "remain-on-exit", "off");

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
    install_launch_keybindings(tmux_bin, ctx.monitor_bin, opts);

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
    let create_args = build_new_session_args(&NewSessionSpec {
        session_name: &session_name,
        window_name: &window_name,
        cwd: &ctx.opts.current_dir,
        size,
        env: ctx.env,
        env_sync: ctx.env_sync,
        extra_agent_env: ctx.extra_agent_env,
        agent_bin: ctx.agent_bin,
        agent_args: &ctx.plan.agent_args,
    });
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
    let create_args = build_new_window_args(&NewWindowSpec {
        window_name: &window_name,
        cwd: &ctx.opts.current_dir,
        env: ctx.env,
        env_sync: ctx.env_sync,
        extra_agent_env: ctx.extra_agent_env,
        agent_bin: ctx.agent_bin,
        agent_args: &ctx.plan.agent_args,
    });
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
    // Preserve the caller's profile delta on the agent pane (without mutating the shared
    // tmux session) so `prefix + t` (`tmux-term`) opens with the same active profile.
    store_pane_env_sync(ctx.tmux_bin, agent_pane, ctx.env_sync);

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
    let monitor_args = build_monitor_args_with_root(
        ctx.opts,
        &ctx.plan.binding,
        Some(our_pid),
        Some(&current_pane),
        ctx.monitor_root,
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
    set_pane_option(ctx.tmux_bin, &footer_pane, "remain-on-exit", "off");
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
    // Preserve the caller's profile delta on the agent pane (without mutating the shared
    // tmux session) so `prefix + t` (`tmux-term`) inherits the active pane's profile.
    store_pane_env_sync(ctx.tmux_bin, &current_pane, ctx.env_sync);
    if let Some(session_id) = query_pane_session_id(ctx.tmux_bin, &current_pane) {
        configure_session_status_bar(ctx.tmux_bin, &session_id, ctx.monitor_bin, ctx.opts, false);
    }
    install_launch_keybindings(ctx.tmux_bin, ctx.monitor_bin, ctx.opts);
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
