use super::env::{
    AgentEnvSync, ForwardedEnv, build_env_exec_argv, build_env_exec_argv_with_unsets,
};
use crate::cli::{
    DEFAULT_TERM_POPUP_HEIGHT as CLI_DEFAULT_TERM_POPUP_HEIGHT,
    DEFAULT_TERM_POPUP_WIDTH as CLI_DEFAULT_TERM_POPUP_WIDTH, LaunchAgent, LaunchOptions,
};
use std::path::Path;
use std::process::Command;

/// Default tmux prefix key bound to toggle the monitor footer (`prefix + a`).
pub const DEFAULT_TOGGLE_KEY: &str = "a";
/// Default tmux prefix key bound to open the floating agent-flow popup (`prefix + A`).
pub const DEFAULT_POPUP_KEY: &str = "A";
/// Default tmux prefix key bound to open a floating shell terminal popup (`prefix + t`).
pub const DEFAULT_TERM_KEY: &str = "t";
/// Default dimensions for the floating shell terminal popup (`prefix + t`).
pub const DEFAULT_TERM_POPUP_WIDTH: &str = CLI_DEFAULT_TERM_POPUP_WIDTH;
pub const DEFAULT_TERM_POPUP_HEIGHT: &str = CLI_DEFAULT_TERM_POPUP_HEIGHT;
/// Default tmux prefix key bound to toggle the tmux status bar (`prefix + b`).
pub const DEFAULT_STATUS_KEY: &str = "b";
/// Default refresh interval (seconds) for the live `tmux-status` widget.
pub const DEFAULT_STATUS_INTERVAL_SECS: u16 = 2;
/// Minimum `status-right-length` ensured when wiring the `tmux-status` widget so it isn't truncated.
pub(super) const MIN_STATUS_RIGHT_LENGTH: u16 = 160;
/// `status-left-length` for the dedicated standalone `launch` status bar.
pub(super) const DEDICATED_STATUS_LEFT_LENGTH: u16 = 48;
/// Base dark charcoal bar style for dedicated standalone `launch` sessions.
pub(super) const DEDICATED_STATUS_STYLE: &str = "bg=colour235,fg=colour252";
/// Minimal window tab format shown only when a standalone session has >1 window.
pub(super) const DEDICATED_WINDOW_STATUS_CURRENT_FORMAT: &str = "#[fg=colour255,bg=colour238,bold]#{?#{>:#{session_windows},1}, #I:#W ,}#[fg=colour252,bg=colour235,nobold]";
pub(super) const DEDICATED_WINDOW_STATUS_FORMAT: &str =
    "#[fg=colour245,bg=colour235]#{?#{>:#{session_windows},1}, #I:#W ,}";
/// Safe byte budget for caller environment overrides added to a single tmux
/// `new-session` / `new-window` command, staying well below tmux's `IMSG_MAXSIZE` (16 KiB).
pub(super) const MAX_TMUX_CREATE_ENV_BYTES: usize = 10_000;

/// Inputs for [`build_display_popup_args`].
pub struct DisplayPopupSpec<'a> {
    pub width: &'a str,
    pub height: &'a str,
    pub client: Option<&'a str>,
    pub cwd: &'a Path,
    pub borderless: bool,
    pub env: &'a ForwardedEnv,
    pub monitor_bin: &'a Path,
    pub monitor_args: &'a [String],
}

/// Builds the tmux `display-popup` arguments for `agent-manager tmux-popup`.
///
/// When `spec.borderless` is `true`, passes `-B` (tmux 3.3+) so `agent-manager`'s own
/// rounded outline (`╭─ <session> ─╮`) acts as the single crisp popup border.
pub fn build_display_popup_args(spec: &DisplayPopupSpec<'_>) -> Vec<String> {
    let mut args = vec!["display-popup".to_owned(), "-E".to_owned()];
    if spec.borderless {
        args.push("-B".to_owned());
    }
    if let Some(c) = spec.client.filter(|s| !s.trim().is_empty()) {
        args.push("-c".to_owned());
        args.push(c.to_owned());
    }
    args.push("-w".to_owned());
    args.push(spec.width.to_owned());
    args.push("-h".to_owned());
    args.push(spec.height.to_owned());
    args.push("-d".to_owned());
    args.push(spec.cwd.to_string_lossy().into_owned());
    spec.env.push_tmux_flags(&mut args);
    args.push("--".to_owned());
    args.extend(build_env_exec_argv(spec.monitor_bin, spec.monitor_args));
    args
}

/// Inputs for [`build_new_session_args`].
pub struct NewSessionSpec<'a> {
    pub session_name: &'a str,
    pub window_name: &'a str,
    pub cwd: &'a Path,
    pub size: (u16, u16),
    pub env: &'a ForwardedEnv,
    pub env_sync: &'a AgentEnvSync,
    pub extra_agent_env: &'a [(String, String)],
    pub agent_bin: &'a Path,
    pub agent_args: &'a [String],
}

/// Inputs for [`build_new_window_args`].
pub struct NewWindowSpec<'a> {
    pub window_name: &'a str,
    pub cwd: &'a Path,
    pub env: &'a ForwardedEnv,
    pub env_sync: &'a AgentEnvSync,
    pub extra_agent_env: &'a [(String, String)],
    pub agent_bin: &'a Path,
    pub agent_args: &'a [String],
}

fn append_agent_env_and_exec(
    args: &mut Vec<String>,
    env: &ForwardedEnv,
    env_sync: &AgentEnvSync,
    extra_agent_env: &[(String, String)],
    agent_bin: &Path,
    agent_args: &[String],
) {
    env.push_tmux_flags(args);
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
}

/// Builds the tmux `new-session` arguments (for launching outside `$TMUX`).
pub fn build_new_session_args(spec: &NewSessionSpec<'_>) -> Vec<String> {
    let (cols, rows) = spec.size;
    let mut args = vec![
        "new-session".to_owned(),
        "-d".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{session_id} #{window_id} #{pane_id} #{pane_pid}".to_owned(),
        "-s".to_owned(),
        spec.session_name.to_owned(),
        "-n".to_owned(),
        spec.window_name.to_owned(),
        "-c".to_owned(),
        spec.cwd.to_string_lossy().into_owned(),
        "-x".to_owned(),
        cols.to_string(),
        "-y".to_owned(),
        rows.to_string(),
    ];
    append_agent_env_and_exec(
        &mut args,
        spec.env,
        spec.env_sync,
        spec.extra_agent_env,
        spec.agent_bin,
        spec.agent_args,
    );
    args
}

/// Builds the tmux `new-window` arguments (when `-w` / `--new-window` is passed inside `$TMUX`).
pub fn build_new_window_args(spec: &NewWindowSpec<'_>) -> Vec<String> {
    let mut args = vec![
        "new-window".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{window_id} #{pane_id} #{pane_pid}".to_owned(),
        "-n".to_owned(),
        spec.window_name.to_owned(),
        "-c".to_owned(),
        spec.cwd.to_string_lossy().into_owned(),
    ];
    append_agent_env_and_exec(
        &mut args,
        spec.env,
        spec.env_sync,
        spec.extra_agent_env,
        spec.agent_bin,
        spec.agent_args,
    );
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

/// Maximum character length for the dynamic session title embedded in tmux's
/// `set-titles-string` (Ghostty/terminal tab title).
pub const MAX_TERMINAL_TITLE_CHARS: usize = 60;

/// Sanitizes a live agent session title for terminal/Ghostty window titles:
/// strips control characters, collapses whitespace to single spaces, and truncates
/// long titles cleanly with `…`.
pub fn sanitize_terminal_title(raw: &str, max_chars: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(max_chars + 4));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let char_count = trimmed.chars().count();
    if max_chars == 0 || char_count <= max_chars {
        return Some(trimmed.to_owned());
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    Some(out)
}

/// Builds the session-scoped tmux `set-titles-string` format for Ghostty/terminal tabs:
/// - With `ACTIVE_PROFILE`: `<profile>:<live session title or fallback>`
/// - Without `ACTIVE_PROFILE`: `<live session title or fallback>`
///
/// Reads the dynamic session option `#{@am_session_title}` updated live by `agent-manager`
/// and falls back to `fallback_title` (custom `--session-name` or project directory basename)
/// until the agent session produces a title.
pub fn build_terminal_title_string(active_profile: Option<&str>, fallback_title: &str) -> String {
    let fallback_clean = sanitize_terminal_title(fallback_title, MAX_TERMINAL_TITLE_CHARS)
        .unwrap_or_else(|| "agent-manager".to_owned());
    let fallback = escape_tmux_format_text(&fallback_clean);
    let title_expr =
        format!("#{{?#{{!=:#{{@am_session_title}},}},#{{@am_session_title}},{fallback}}}");
    match active_profile
        .and_then(|p| sanitize_terminal_title(p, 32))
        .map(|p| escape_tmux_format_text(&p))
    {
        Some(profile) => format!("{profile}:{title_expr}"),
        None => title_expr,
    }
}

/// Resolves the fallback terminal title for a launched session (`--session-name` if given,
/// otherwise the project directory basename).
pub fn launch_fallback_title(opts: &LaunchOptions) -> String {
    opts.session_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            opts.current_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("agent-manager")
        .to_owned()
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
    let mut items: Vec<String> = Vec::with_capacity(4);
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
    if !opts.no_term_key {
        let key = escape_tmux_format_text(effective_term_key(opts));
        items.push(format!("#[fg=colour248]{prefix} {key}#[fg=colour244] term"));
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
/// the live agent flow widget followed by subtle shortcut hints.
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
pub(super) fn sh_double_quote_token(s: &str) -> String {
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

/// Returns the effective tmux prefix key used to open a floating shell terminal popup.
pub fn effective_term_key(opts: &LaunchOptions) -> &str {
    opts.term_key.as_deref().unwrap_or(DEFAULT_TERM_KEY)
}

/// Builds the tmux `bind-key` arguments to toggle a persistent floating shell terminal popup
/// inheriting the active pane/session profile (`prefix + t` or `prefix + d` hides while
/// commands keep running; `exit` or `Ctrl+d` closes the shell).
pub fn build_term_bind_args(key: &str, monitor_bin: &Path) -> Vec<String> {
    let bin = sh_double_quote_token(&monitor_bin.to_string_lossy());
    let shell_cmd = format!(
        "{bin} tmux-term -c \"#{{client_name}}\" -W \"{DEFAULT_TERM_POPUP_WIDTH}\" -H \"{DEFAULT_TERM_POPUP_HEIGHT}\" \"#{{pane_id}}\""
    );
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

/// Decides whether the default terminal popup key (`prefix + t`) may be bound without
/// clobbering a user's custom binding.
///
/// Stock tmux binds `prefix + t` to `clock-mode`, so this allows binding when unbound,
/// still pointing to stock `clock-mode`, pointing to our `tmux-term`, or upgrading a
/// previous `agent-manager` `display-popup` binding.
pub fn should_bind_default_term_key(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok
        || list_keys_stdout.contains("clock-mode")
        || list_keys_stdout.contains("tmux-term")
        || list_keys_stdout.contains("display-popup")
}

/// Builds the tmux `bind-key -n Escape` arguments for floating `agent-manager` popups
/// without affecting normal panes:
/// - Inside `am-term-*` (persistent shell popup): single `Esc` forwards immediately to the
///   pane (so `vim` and other TUI apps work with zero lag) and arms a short double-`Esc`
///   window (`400ms`); a second `Esc` within that window detaches the popup while keeping
///   running jobs alive.
/// - Inside `am-md-*` (Markdown `glow -p` popup): single `Esc` runs `kill-session`.
/// - Everywhere else: `send-keys Escape` (passes `Esc` through normally).
pub fn build_popup_escape_bind_args(monitor_bin: &Path) -> Vec<String> {
    let bin = super::tmux_config::escape_tmux_single_quoted_token(&sh_double_quote_token(
        &monitor_bin.to_string_lossy(),
    ));
    let term_branch = format!(
        "if-shell -F '#{{!=:#{{@am_term_esc_armed}},}}' \
         {{ set-option -u @am_term_esc_armed ; detach-client }} \
         {{ send-keys Escape ; set-option -F @am_term_esc_seq '#{{e|+:#{{@am_term_esc_seq}},1}}' ; set-option -F @am_term_esc_armed '#{{@am_term_esc_seq}}' ; run-shell -b '{bin} tmux-term --disarm-escape \"#{{session_name}}\" \"#{{@am_term_esc_seq}}\" --socket \"#{{socket_path}}\"' }}"
    );
    vec![
        "bind-key".to_owned(),
        "-n".to_owned(),
        "Escape".to_owned(),
        "if-shell".to_owned(),
        "-F".to_owned(),
        "#{m:am-term-*,#{session_name}}".to_owned(),
        term_branch,
        "if-shell -F '#{m:am-md-*,#{session_name}}' 'kill-session' 'send-keys Escape'".to_owned(),
    ]
}

/// Decides whether `bind-key -n Escape` may be registered without clobbering a user's binding.
pub fn should_bind_default_popup_escape(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok || list_keys_stdout.contains("am-term-*")
}

/// Ensures `bind-key -n Escape` is wired for floating `agent-manager` popups when unbound
/// or already pointing to our popup-escape handler (never clobbers custom user bindings).
pub(super) fn ensure_popup_escape_binding(tmux_bin: &Path, monitor_bin: &Path) {
    let Ok(output) = Command::new(tmux_bin)
        .args(["list-keys", "-T", "root", "Escape"])
        .output()
    else {
        return;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    if should_bind_default_popup_escape(output.status.success(), &stdout) {
        let bind_args = build_popup_escape_bind_args(monitor_bin);
        run_tmux_vec_quiet(tmux_bin, &bind_args);
    }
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

pub(super) fn default_session_name(opts: &LaunchOptions, suffix: &str) -> String {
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

pub(super) fn default_window_name(opts: &LaunchOptions) -> String {
    opts.session_name
        .clone()
        .unwrap_or_else(|| opts.agent.display_name().to_owned())
}

pub(super) fn run_tmux_raw_output(tmux_bin: &Path, args: &[String]) -> Result<String, String> {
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

pub(super) fn run_tmux_output(tmux_bin: &Path, args: &[String]) -> Result<String, String> {
    run_tmux_raw_output(tmux_bin, args).map(|s| s.trim().to_owned())
}

pub(super) fn run_tmux_quiet(tmux_bin: &Path, args: &[&str]) {
    let _ = Command::new(tmux_bin).args(args).output();
}

pub(super) fn run_tmux_vec_quiet(tmux_bin: &Path, args: &[String]) {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_tmux_quiet(tmux_bin, &refs);
}

pub(super) fn set_pane_option(tmux_bin: &Path, pane_id: &str, option: &str, value: &str) {
    run_tmux_quiet(
        tmux_bin,
        &["set-option", "-p", "-t", pane_id, option, value],
    );
}

pub(super) fn unset_pane_option(tmux_bin: &Path, pane_id: &str, option: &str) {
    run_tmux_quiet(tmux_bin, &["set-option", "-pu", "-t", pane_id, option]);
}

pub(super) fn set_or_unset_pane_option(
    tmux_bin: &Path,
    pane_id: &str,
    option: &str,
    value: Option<&str>,
) {
    match value {
        Some(v) => set_pane_option(tmux_bin, pane_id, option, v),
        None => unset_pane_option(tmux_bin, pane_id, option),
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

pub(super) fn install_launch_keybindings(
    tmux_bin: &Path,
    monitor_bin: &Path,
    opts: &LaunchOptions,
) {
    if !opts.no_toggle_key {
        let key = effective_toggle_key(opts);
        install_prefix_key_with_shift_aliases(
            tmux_bin,
            key,
            opts.toggle_key.is_none(),
            should_bind_default_key,
            |k| build_toggle_bind_args(k, monitor_bin),
        );
    }
    if !opts.no_popup_key {
        let key = effective_popup_key(opts);
        install_prefix_key_with_shift_aliases(
            tmux_bin,
            key,
            opts.popup_key.is_none(),
            should_bind_default_popup_key,
            |k| build_popup_bind_args(k, monitor_bin),
        );
    }
    if !opts.no_term_key {
        let key = effective_term_key(opts);
        for alias in extended_shift_key_aliases(key) {
            install_guarded_prefix_key(
                tmux_bin,
                &alias,
                true,
                &should_bind_default_term_key,
                &|k| build_term_bind_args(k, monitor_bin),
            );
        }
    }
    if !opts.no_status_key {
        let key = effective_status_key(opts);
        install_prefix_key_with_shift_aliases(
            tmux_bin,
            key,
            opts.status_key.is_none(),
            should_bind_default_status_key,
            build_status_bind_args,
        );
    }
}

pub(super) fn query_session_option(
    tmux_bin: &Path,
    session_id: &str,
    option: &str,
) -> Option<String> {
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

pub(super) fn query_pane_session_id(tmux_bin: &Path, pane_id: &str) -> Option<String> {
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

pub(super) fn query_pane_format(tmux_bin: &Path, pane_id: &str, format: &str) -> Option<String> {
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

/// Configures `session_id` by rendering and sourcing the tmux configuration template
/// (`$XDG_CONFIG_HOME/agent-manager/tmux.conf` / `~/.config/agent-manager/tmux.conf`
/// when present, otherwise the built-in `crates/cli/assets/tmux.conf.tmpl`).
pub(super) fn configure_session_status_bar(
    tmux_bin: &Path,
    session_id: &str,
    monitor_bin: &Path,
    opts: &LaunchOptions,
    standalone: bool,
) {
    super::tmux_config::configure_session_from_template(
        tmux_bin,
        session_id,
        monitor_bin,
        opts,
        standalone,
    );
}
