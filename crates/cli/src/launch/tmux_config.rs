//! Template-driven tmux session configuration (`tmux.conf.tmpl` + optional user override).
//!
//! Renders either `$XDG_CONFIG_HOME/agent-manager/tmux.conf` (falling back to
//! `~/.config/agent-manager/tmux.conf`) or the built-in `crates/cli/assets/tmux.conf.tmpl`,
//! expands `{{placeholders}}` and `# @if <flag>` / `# @endif` blocks, and applies the result
//! via `tmux source-file` on a short-lived temporary file.

use super::tmux::{
    DEDICATED_STATUS_LEFT_LENGTH, DEDICATED_STATUS_STYLE, DEDICATED_WINDOW_STATUS_CURRENT_FORMAT,
    DEDICATED_WINDOW_STATUS_FORMAT, DEFAULT_STATUS_INTERVAL_SECS, DEFAULT_TERM_POPUP_HEIGHT,
    DEFAULT_TERM_POPUP_WIDTH, MIN_STATUS_RIGHT_LENGTH, build_dedicated_status_left,
    build_dedicated_status_right, build_embedded_status_widget, build_terminal_title_string,
    effective_term_key, format_tmux_prefix_hint, launch_fallback_title, merge_status_right,
    query_session_option, run_tmux_raw_output, run_tmux_vec_quiet, sh_double_quote_token,
    should_bind_default_popup_escape, should_bind_default_term_key,
};
use crate::cli::{DEFAULT_MD_POPUP_HEIGHT, DEFAULT_MD_POPUP_WIDTH, LaunchOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Built-in tmux session configuration template with `{{placeholder}}` tokens.
pub const DEFAULT_TMUX_CONF_TEMPLATE: &str = include_str!("../../assets/tmux.conf.tmpl");

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Origin of the active tmux configuration template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxConfigSource {
    BuiltIn,
    UserOverride(PathBuf),
}

impl TmuxConfigSource {
    pub fn display_label(&self) -> String {
        match self {
            Self::BuiltIn => "built-in template".to_owned(),
            Self::UserOverride(path) => format!("user override ({})", path.display()),
        }
    }
}

/// Resolves the optional user tmux template override path:
/// `$XDG_CONFIG_HOME/agent-manager/tmux.conf`, falling back to
/// `$HOME/.config/agent-manager/tmux.conf`.
pub fn resolve_user_tmux_conf_path(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("agent-manager").join("tmux.conf"))
}

/// Loads the user override template when present and readable, otherwise falls back
/// to [`DEFAULT_TMUX_CONF_TEMPLATE`].
pub fn load_tmux_conf_template(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> (TmuxConfigSource, String) {
    if let Some(path) = resolve_user_tmux_conf_path(xdg_config_home, home) {
        if path.is_file() {
            if let Ok(content) = std::fs::read_to_string(&path) {
                return (TmuxConfigSource::UserOverride(path), content);
            }
        }
    }
    (
        TmuxConfigSource::BuiltIn,
        DEFAULT_TMUX_CONF_TEMPLATE.to_owned(),
    )
}

/// Escapes `raw` for placement inside tmux double quotes (`"..."`) in a `.tmux.conf` file.
///
/// Outside single quotes, tmux expands `\`, `"`, `$VAR`, and a leading `~`.
pub fn escape_tmux_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for (idx, ch) in raw.chars().enumerate() {
        match ch {
            '\\' | '"' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            '~' if idx == 0 => {
                out.push_str("\\~");
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Escapes `raw` for placement inside tmux single quotes (`'...'`) in a `.tmux.conf` file.
///
/// Tmux treats everything inside `'...'` literally except `'`, which is spliced via `'"'"'`.
pub fn escape_tmux_single_quoted_token(raw: &str) -> String {
    raw.replace('\'', "'\"'\"'")
}

/// Values and conditional flags injected into `tmux.conf.tmpl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxTemplateContext {
    pub session_id: String,
    pub monitor_bin: String,
    pub status: String,
    pub status_interval: u16,
    pub status_style: String,
    pub status_left_length: u16,
    pub status_left: String,
    pub status_right_length: u16,
    pub status_right: String,
    pub embedded_status_right: String,
    pub window_status_current_format: String,
    pub window_status_format: String,
    pub set_titles_string: String,
    pub md_popup_width: String,
    pub md_popup_height: String,
    pub term_key: String,
    pub term_popup_width: String,
    pub term_popup_height: String,
    pub enable_hyperlinks: bool,
    pub bind_md_mouse: bool,
    pub bind_md_copy: bool,
    pub bind_term_key: bool,
    pub bind_popup_escape: bool,
    pub standalone: bool,
    pub embedded_status: bool,
    pub embedded_status_right_changed: bool,
    pub embedded_status_right_length_changed: bool,
}

impl TmuxTemplateContext {
    fn condition(&self, name: &str) -> bool {
        match name {
            "enable_hyperlinks" => self.enable_hyperlinks,
            "bind_md_mouse" => self.bind_md_mouse,
            "bind_md_copy" => self.bind_md_copy,
            "bind_term_key" => self.bind_term_key,
            "bind_popup_escape" => self.bind_popup_escape,
            "standalone" => self.standalone,
            "embedded_status" => self.embedded_status,
            "embedded_status_right_changed" => self.embedded_status_right_changed,
            "embedded_status_right_length_changed" => self.embedded_status_right_length_changed,
            _ => false,
        }
    }
}

/// Renders `template` by evaluating `# @if <flag>` / `# @endif` conditional blocks
/// and substituting all `{{placeholder}}` tokens with properly escaped values.
pub fn render_tmux_conf_template(template: &str, ctx: &TmuxTemplateContext) -> String {
    let session_id = escape_tmux_single_quoted_token(&ctx.session_id);
    let monitor_bin = escape_tmux_single_quoted_token(&ctx.monitor_bin);
    let status_interval = ctx.status_interval.to_string();
    let status_style = escape_tmux_double_quoted(&ctx.status_style);
    let status_left_length = ctx.status_left_length.to_string();
    let status_left = escape_tmux_double_quoted(&ctx.status_left);
    let status_right_length = ctx.status_right_length.to_string();
    let status_right = escape_tmux_double_quoted(&ctx.status_right);
    let embedded_status_right = escape_tmux_double_quoted(&ctx.embedded_status_right);
    let window_current = escape_tmux_double_quoted(&ctx.window_status_current_format);
    let window_inactive = escape_tmux_double_quoted(&ctx.window_status_format);
    let set_titles_string = escape_tmux_double_quoted(&ctx.set_titles_string);
    let md_popup_width = escape_tmux_single_quoted_token(&ctx.md_popup_width);
    let md_popup_height = escape_tmux_single_quoted_token(&ctx.md_popup_height);
    let term_key = escape_tmux_double_quoted(&ctx.term_key);
    let term_popup_width = escape_tmux_single_quoted_token(&ctx.term_popup_width);
    let term_popup_height = escape_tmux_single_quoted_token(&ctx.term_popup_height);

    let replacements: [(&str, &str); 18] = [
        ("{{session_id}}", &session_id),
        ("{{monitor_bin}}", &monitor_bin),
        ("{{status}}", &ctx.status),
        ("{{status_interval}}", &status_interval),
        ("{{status_style}}", &status_style),
        ("{{status_left_length}}", &status_left_length),
        ("{{status_left}}", &status_left),
        ("{{status_right_length}}", &status_right_length),
        ("{{status_right}}", &status_right),
        ("{{embedded_status_right}}", &embedded_status_right),
        ("{{window_status_current_format}}", &window_current),
        ("{{window_status_format}}", &window_inactive),
        ("{{set_titles_string}}", &set_titles_string),
        ("{{md_popup_width}}", &md_popup_width),
        ("{{md_popup_height}}", &md_popup_height),
        ("{{term_key}}", &term_key),
        ("{{term_popup_width}}", &term_popup_width),
        ("{{term_popup_height}}", &term_popup_height),
    ];

    let mut cond_stack: Vec<bool> = Vec::new();
    let mut rendered = String::with_capacity(template.len());

    for raw_line in template.lines() {
        let trimmed = raw_line.trim();
        if let Some(cond_name) = trimmed.strip_prefix("# @if ") {
            let parent_active = cond_stack.iter().all(|&b| b);
            cond_stack.push(parent_active && ctx.condition(cond_name.trim()));
            continue;
        }
        if trimmed == "# @endif" {
            let _ = cond_stack.pop();
            continue;
        }
        if !cond_stack.iter().all(|&b| b) || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut line = raw_line.to_owned();
        for (needle, value) in replacements {
            if line.contains(needle) {
                line = line.replace(needle, value);
            }
        }
        rendered.push_str(&line);
        rendered.push('\n');
    }

    rendered
}

/// Decides whether `terminal-features` still needs `,*:hyperlinks` appended.
pub fn should_enable_hyperlinks(terminal_features_stdout: &str) -> bool {
    !terminal_features_stdout
        .lines()
        .any(|line| line.contains("*:hyperlinks"))
}

/// Decides whether a markdown-open keybinding may be bound without clobbering a user's binding.
pub fn should_bind_default_md_key(list_keys_ok: bool, list_keys_stdout: &str) -> bool {
    !list_keys_ok || list_keys_stdout.contains("tmux-open")
}

fn query_should_enable_hyperlinks(tmux_bin: &Path) -> bool {
    let stdout = run_tmux_raw_output(
        tmux_bin,
        &[
            "show-options".to_owned(),
            "-s".to_owned(),
            "terminal-features".to_owned(),
        ],
    )
    .unwrap_or_default();
    should_enable_hyperlinks(&stdout)
}

fn query_should_bind_md_key(tmux_bin: &Path, table: &str, key: &str) -> bool {
    let Ok(output) = Command::new(tmux_bin)
        .args(["list-keys", "-T", table, key])
        .output()
    else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    should_bind_default_md_key(output.status.success(), &stdout)
}

fn query_should_bind_term_key(tmux_bin: &Path, opts: &LaunchOptions) -> bool {
    if opts.no_term_key {
        return false;
    }
    if opts.term_key.is_some() {
        return true;
    }
    let key = effective_term_key(opts);
    let Ok(output) = Command::new(tmux_bin)
        .args(["list-keys", "-T", "prefix", key])
        .output()
    else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    should_bind_default_term_key(output.status.success(), &stdout)
}

fn query_should_bind_popup_escape(tmux_bin: &Path) -> bool {
    let Ok(output) = Command::new(tmux_bin)
        .args(["list-keys", "-T", "root", "Escape"])
        .output()
    else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    should_bind_default_popup_escape(output.status.success(), &stdout)
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `rendered` to a short-lived temporary file and applies it via `tmux source-file`.
pub fn apply_rendered_tmux_conf(tmux_bin: &Path, rendered: &str) {
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = std::env::temp_dir().join(format!("agent-manager-tmux-{pid}-{seq}.conf"));
    if std::fs::write(&tmp_path, rendered).is_err() {
        return;
    }
    let _guard = TempFileGuard(tmp_path.clone());
    let path_str = tmp_path.to_string_lossy().into_owned();
    run_tmux_vec_quiet(tmux_bin, &["source-file".to_owned(), path_str]);
}

/// Builds a [`TmuxTemplateContext`] for standalone or existing-session `launch`, renders the
/// active template (user override or built-in), and applies it via `tmux source-file`.
pub(super) fn configure_session_from_template(
    tmux_bin: &Path,
    session_id: &str,
    monitor_bin: &Path,
    opts: &LaunchOptions,
    standalone: bool,
) {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let (_source, template) = load_tmux_conf_template(xdg.as_deref(), home.as_deref());

    let prefix_raw = if standalone {
        query_session_option(tmux_bin, session_id, "prefix").unwrap_or_default()
    } else {
        String::new()
    };
    let prefix_hint = format_tmux_prefix_hint(&prefix_raw);
    let status_left = build_dedicated_status_left(opts);
    let status_right = build_dedicated_status_right(monitor_bin, opts, &prefix_hint);
    let active_profile = std::env::var("ACTIVE_PROFILE").ok();
    let fallback_title = launch_fallback_title(opts);
    let set_titles_string = build_terminal_title_string(active_profile.as_deref(), &fallback_title);

    let embedded_status = !standalone && opts.tmux_status;
    let (
        embedded_status_right,
        embedded_status_right_changed,
        embedded_status_right_length_changed,
    ) = if embedded_status {
        let current_right =
            query_session_option(tmux_bin, session_id, "status-right").unwrap_or_default();
        let widget = build_embedded_status_widget(monitor_bin);
        let merged = merge_status_right(&current_right, &widget);
        let current_len = query_session_option(tmux_bin, session_id, "status-right-length")
            .and_then(|s| s.trim().parse::<u16>().ok());
        let len_changed = current_len.is_none_or(|n| n < MIN_STATUS_RIGHT_LENGTH);
        match merged {
            Some(v) => (v, true, len_changed),
            None => (String::new(), false, len_changed),
        }
    } else {
        (String::new(), false, false)
    };

    let ctx = TmuxTemplateContext {
        session_id: session_id.to_owned(),
        monitor_bin: sh_double_quote_token(&monitor_bin.to_string_lossy()),
        status: if opts.tmux_status { "on" } else { "off" }.to_owned(),
        status_interval: DEFAULT_STATUS_INTERVAL_SECS,
        status_style: DEDICATED_STATUS_STYLE.to_owned(),
        status_left_length: DEDICATED_STATUS_LEFT_LENGTH,
        status_left,
        status_right_length: MIN_STATUS_RIGHT_LENGTH,
        status_right,
        embedded_status_right,
        window_status_current_format: DEDICATED_WINDOW_STATUS_CURRENT_FORMAT.to_owned(),
        window_status_format: DEDICATED_WINDOW_STATUS_FORMAT.to_owned(),
        set_titles_string,
        md_popup_width: DEFAULT_MD_POPUP_WIDTH.to_owned(),
        md_popup_height: DEFAULT_MD_POPUP_HEIGHT.to_owned(),
        term_key: effective_term_key(opts).to_owned(),
        term_popup_width: DEFAULT_TERM_POPUP_WIDTH.to_owned(),
        term_popup_height: DEFAULT_TERM_POPUP_HEIGHT.to_owned(),
        enable_hyperlinks: query_should_enable_hyperlinks(tmux_bin),
        bind_md_mouse: query_should_bind_md_key(tmux_bin, "root", "C-MouseDown1Pane"),
        bind_md_copy: query_should_bind_md_key(tmux_bin, "copy-mode-vi", "o"),
        bind_term_key: query_should_bind_term_key(tmux_bin, opts),
        bind_popup_escape: query_should_bind_popup_escape(tmux_bin),
        standalone,
        embedded_status,
        embedded_status_right_changed,
        embedded_status_right_length_changed,
    };

    let rendered = render_tmux_conf_template(&template, &ctx);
    apply_rendered_tmux_conf(tmux_bin, &rendered);
}
