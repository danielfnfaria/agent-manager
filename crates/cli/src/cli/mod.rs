//! `agent-manager` command line (14.1): argument parsing and help text. Pure
//! function: does not read the environment nor touch disk, so the unit tests
//! cover everything without spawning a process.

mod help;
mod launch;
mod memory;
mod tmux;

#[cfg(test)]
mod tests;

pub use help::{
    help_text, install_help_text, launch_help_text, mcp_help_text, memory_help_text,
    tmux_open_help_text, tmux_popup_help_text, tmux_status_help_text, tmux_term_help_text,
    uninstall_help_text, version_text,
};

use crate::memory_cli::{
    InstallMemoryCliOptions, McpOptions, MemoryCommand, UninstallMemoryCliOptions,
};
use monitor::discovery::{Request, SourceChoice};
use monitor::headless;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NAME: &str = "agent-manager";

/// Usage summary: goes to `stderr` along with the argument error (code 2).
pub const USAGE: &str = "usage: agent-manager [monitor] [--auto] [--source auto|claude|antigravity|opencode|codex] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]\n       agent-manager install memory [--agent all|claude|agy|antigravity|opencode|codex] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]\n       agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode|codex] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]\n       agent-manager launch [OPTIONS] <claude|agy|antigravity|opencode|codex> [--] [AGENT_ARGS...]\n       agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]\n       agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|feedback|prune|path|web|handoff|hook> [OPTIONS]\n       agent-manager tmux-toggle [PANE_ID]\n       agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]\n       agent-manager tmux-term [-W|--width W] [-H|--height H] [-c|--client CLIENT] [--cwd DIR] [PANE_ID]\n       agent-manager tmux-open [--hyperlink URL] [--word TEXT] [--cwd DIR] [-W|--width W] [-H|--height H] [-c|--client CLIENT]\n       agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode|codex] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]\n       agent-manager --headless [--auto] [--source auto|claude|antigravity|opencode|codex] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]\n       agent-manager --help | --version";

pub const INSTALL_USAGE: &str = "usage: agent-manager install memory [--agent all|claude|agy|antigravity|opencode|codex] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]";

pub const UNINSTALL_USAGE: &str = "usage: agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode|codex] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]";

pub const LAUNCH_USAGE: &str = "usage: agent-manager launch [-H|--height N] [--no-auto-resize] [--no-follow] [--boxes-only] [-w|--new-window] [--in-place|--here] [--toggle-key KEY | --no-toggle-key] [--popup-key KEY | --no-popup-key] [--term-key KEY | --no-term-key] [--status-key KEY | --no-status-key] [--session-name NAME] [--log-lines N] [--tmux-status | --no-tmux-status] [--memory | --no-memory] [--vault DIR] [--dry-run] <claude|agy|antigravity|opencode|codex> [--] [AGENT_ARGS...]";

pub const MCP_USAGE: &str =
    "usage: agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]";

pub const MEMORY_USAGE: &str = "usage: agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|feedback|prune|path|web|handoff|hook> [OPTIONS]";

pub const TMUX_TOGGLE_USAGE: &str = "usage: agent-manager tmux-toggle [PANE_ID]";

pub const TMUX_POPUP_USAGE: &str =
    "usage: agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]";

pub const TMUX_TERM_USAGE: &str = "usage: agent-manager tmux-term [-W|--width W] [-H|--height H] [-c|--client CLIENT] [--cwd DIR] [PANE_ID]";

pub const TMUX_OPEN_USAGE: &str = "usage: agent-manager tmux-open [--hyperlink URL] [--word TEXT] [--cwd DIR] [-W|--width W] [-H|--height H] [-c|--client CLIENT]";

pub const TMUX_STATUS_USAGE: &str = "usage: agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode|codex] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]";

/// Default number of visible log lines in the tmux footer.
pub const DEFAULT_LAUNCH_LOG_LINES: u16 = 5;
/// Default floating popup dimensions for `agent-manager tmux-popup`.
pub const DEFAULT_POPUP_WIDTH: &str = "85%";
pub const DEFAULT_POPUP_HEIGHT: &str = "55%";
/// Default floating popup dimensions for `agent-manager tmux-term`.
pub const DEFAULT_TERM_POPUP_WIDTH: &str = "85%";
pub const DEFAULT_TERM_POPUP_HEIGHT: &str = "80%";
/// Default double-Esc detection window (in milliseconds) to hide `agent-manager tmux-term`.
pub const DEFAULT_TERM_DOUBLE_ESC_MS: u64 = 400;
/// Default floating popup dimensions for `agent-manager tmux-open`.
pub const DEFAULT_MD_POPUP_WIDTH: &str = "85%";
pub const DEFAULT_MD_POPUP_HEIGHT: &str = "85%";
/// Default maximum sub-agent dots rendered by `agent-manager tmux-status`.
pub const DEFAULT_STATUS_MAX_DOTS: usize = 8;
/// Default maximum hits returned by `agent-manager memory search`.
pub const DEFAULT_MEMORY_SEARCH_LIMIT: usize = 10;

/// Agent supported by `agent-manager launch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAgent {
    Claude,
    Antigravity,
    OpenCode,
    Codex,
}

impl LaunchAgent {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "agy" | "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// Executable name searched in `PATH`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
        }
    }

    /// `--source` value passed to the spawned footer monitor.
    pub const fn source_flag(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
        }
    }

    pub const fn source_choice(self) -> SourceChoice {
        match self {
            Self::Claude => SourceChoice::Claude,
            Self::Antigravity => SourceChoice::Antigravity,
            Self::OpenCode => SourceChoice::OpenCode,
            Self::Codex => SourceChoice::Codex,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
        }
    }
}

/// Options parsed for `agent-manager launch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    pub agent: LaunchAgent,
    pub agent_args: Vec<String>,
    pub current_dir: PathBuf,
    pub height: Option<u16>,
    pub auto_resize: bool,
    pub no_follow: bool,
    pub boxes_only: bool,
    pub in_place: bool,
    pub new_window: bool,
    pub toggle_key: Option<String>,
    pub no_toggle_key: bool,
    pub popup_key: Option<String>,
    pub no_popup_key: bool,
    pub term_key: Option<String>,
    pub no_term_key: bool,
    pub status_key: Option<String>,
    pub no_status_key: bool,
    pub session_name: Option<String>,
    pub log_lines: u16,
    pub tmux_status: bool,
    pub memory: Option<bool>,
    pub vault: Option<PathBuf>,
    pub dry_run: bool,
}

/// Options parsed for `agent-manager tmux-popup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxPopupOptions {
    pub pane_id: Option<String>,
    pub client: Option<String>,
    pub width: String,
    pub height: String,
}

/// Options for disarming a pending double-Esc press inside a floating `am-term-*` popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxTermDisarmEscape {
    pub session_name: String,
    pub seq: String,
    pub socket_path: Option<String>,
    pub delay_ms: u64,
}

/// Options parsed for `agent-manager tmux-term`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxTermOptions {
    pub pane_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub client: Option<String>,
    pub width: String,
    pub height: String,
    pub disarm_escape: Option<TmuxTermDisarmEscape>,
}

/// Options parsed for `agent-manager tmux-open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxOpenOptions {
    pub hyperlink: Option<String>,
    pub word: Option<String>,
    pub cwd: Option<PathBuf>,
    pub client: Option<String>,
    pub width: String,
    pub height: String,
}

/// Color mode for `agent-manager tmux-status` (Fluxo B).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusColorMode {
    /// Color dots by agent state (`Running`=green, `Completed`=dim, `Interrupted`=red, `Unknown`=yellow).
    #[default]
    State,
    /// Color dots by model family (Opus/Sonnet/Haiku/Gemini Pro/Flash) while shapes carry state.
    Model,
    /// Plain text with no tmux `#[...]` style escapes.
    None,
}

/// Options parsed for `agent-manager tmux-status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxStatusOptions {
    pub pane_id: Option<String>,
    pub project: Option<PathBuf>,
    pub current_dir: PathBuf,
    pub source: SourceChoice,
    pub root: Option<PathBuf>,
    pub vault: Option<PathBuf>,
    pub color: StatusColorMode,
    pub max_dots: usize,
    pub show_session: bool,
    pub show_memory: bool,
}

/// Panel-specific runtime options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelOptions {
    pub stats: bool,
    pub logs: bool,
    pub boxes_only: bool,
    pub wait: bool,
    pub wait_new: bool,
    pub follow: bool,
    pub after_ms: Option<i64>,
    pub exclude_sessions: Vec<String>,
    pub tmux_auto_resize: bool,
    pub tmux_pane: Option<String>,
    pub tmux_agent_pane: Option<String>,
    pub log_lines: Option<u16>,
    pub watch_pid: Option<u32>,
}

/// What the user asked for.
#[derive(Debug, Clone)]
pub enum Command {
    Help,
    InstallHelp,
    UninstallHelp,
    LaunchHelp,
    McpHelp,
    MemoryHelp,
    TmuxPopupHelp,
    TmuxTermHelp,
    TmuxOpenHelp,
    TmuxStatusHelp,
    Version,
    /// Installs global stdio MCP memory config and routing rules into agent config files.
    InstallMemory(InstallMemoryCliOptions),
    /// Removes global stdio MCP memory config and managed routing rules from agent config files.
    UninstallMemory(UninstallMemoryCliOptions),
    /// Opens the panel (the main command).
    Panel(Target, PanelOptions),
    /// Mode without a panel: prints a summary per round.
    Headless(Target, headless::Config),
    /// Launches an agent CLI inside tmux with an attached monitor footer split.
    Launch(LaunchOptions),
    /// Runs the stdio MCP server exposing local curated memory tools.
    Mcp(McpOptions),
    /// Manages the curated local Markdown memory vault and inter-agent handoffs.
    Memory(MemoryCommand),
    /// Toggles the agent-manager tmux footer split for the given (or active) pane.
    TmuxToggle(Option<String>),
    /// Opens a floating tmux popup showing only the agent flow (`--boxes-only`; press `b` for logs).
    TmuxPopup(TmuxPopupOptions),
    /// Toggles a persistent floating shell terminal popup inheriting the active pane/session profile.
    TmuxTerm(TmuxTermOptions),
    /// Opens a Markdown (`.md` / `.markdown`) hyperlink or path in a floating `glow -p` tmux popup.
    TmuxOpen(TmuxOpenOptions),
    /// Prints a compact one-line Fluxo B agent flow widget for the tmux status bar.
    TmuxStatus(TmuxStatusOptions),
}

/// Which session to observe.
#[derive(Debug, Clone)]
pub struct Target {
    pub request: Request,
    /// Explicit root directory (`--root`); `None` uses `$HOME/.claude` and `$HOME/.gemini/antigravity-cli`.
    pub root: Option<PathBuf>,
    /// Which session source(s) to search (`--source`).
    pub source: SourceChoice,
    /// Auto-detect active source and best matching session for the current directory (`--auto`).
    pub auto: bool,
}

/// Shared cursor over CLI argument tokens with consistent usage-formatted errors.
pub(super) struct ArgCursor<I> {
    iter: I,
    usage: &'static str,
}

impl<I: Iterator<Item = String>> ArgCursor<I> {
    pub(super) fn new(iter: I, usage: &'static str) -> Self {
        Self { iter, usage }
    }

    pub(super) fn next_arg(&mut self) -> Option<String> {
        self.iter.next()
    }

    pub(super) fn require_value(&mut self, flag: &str) -> Result<String, String> {
        self.iter
            .next()
            .ok_or_else(|| format!("{flag} requires a value\n{}", self.usage))
    }

    pub(super) fn require_non_empty(&mut self, flag: &str) -> Result<String, String> {
        let raw = self.require_value(flag)?;
        if raw.trim().is_empty() {
            return Err(format!("{flag} cannot be empty\n{}", self.usage));
        }
        Ok(raw)
    }

    pub(super) fn require_non_empty_raw(&mut self, flag: &str) -> Result<String, String> {
        let raw = self.require_value(flag)?;
        if raw.is_empty() {
            return Err(format!("{flag} cannot be empty\n{}", self.usage));
        }
        Ok(raw)
    }

    pub(super) fn require_path(&mut self, flag: &str) -> Result<PathBuf, String> {
        self.require_non_empty(flag).map(PathBuf::from)
    }

    pub(super) fn push_if_non_empty(
        &mut self,
        flag: &str,
        dest: &mut Vec<String>,
    ) -> Result<(), String> {
        let raw = self.require_value(flag)?;
        if !raw.trim().is_empty() {
            dest.push(raw);
        }
        Ok(())
    }

    pub(super) fn require_positive_u16(&mut self, flag: &str) -> Result<u16, String> {
        let raw = self.require_value(flag)?;
        parse_positive_u16(flag, &raw, self.usage)
    }

    pub(super) fn require_positive_u32(&mut self, flag: &str) -> Result<u32, String> {
        let raw = self.require_value(flag)?;
        parse_positive_u32(flag, &raw, self.usage)
    }

    pub(super) fn require_positive_usize(&mut self, flag: &str) -> Result<usize, String> {
        let raw = self.require_value(flag)?;
        parse_positive_usize(flag, &raw, self.usage)
    }

    pub(super) fn into_inner(self) -> I {
        self.iter
    }

    pub(super) fn err(&self, message: impl std::fmt::Display) -> String {
        format!("{message}\n{}", self.usage)
    }
}

struct MainParser {
    request: Request,
    root: Option<PathBuf>,
    source: SourceChoice,
    auto: bool,
    explicit_target: Option<&'static str>,
    headless_mode: bool,
    panel_opts: PanelOptions,
    panel_option: Option<String>,
    config: headless::Config,
    headless_option: Option<String>,
}

enum MainTokenResult {
    Continue,
    Help,
    Version,
}

impl MainParser {
    fn new(current_dir: PathBuf) -> Self {
        Self {
            request: Request {
                current_dir,
                ..Request::default()
            },
            root: None,
            source: SourceChoice::Auto,
            auto: false,
            explicit_target: None,
            headless_mode: false,
            panel_opts: PanelOptions::default(),
            panel_option: None,
            config: headless::Config::defaults(Duration::from_secs(10)),
            headless_option: None,
        }
    }

    fn apply_panel_flag<I: Iterator<Item = String>>(
        &mut self,
        flag: &str,
        cursor: &mut ArgCursor<I>,
    ) -> Result<bool, String> {
        match flag {
            "--stats" => self.panel_opts.stats = true,
            "--logs" => self.panel_opts.logs = true,
            "--boxes-only" => self.panel_opts.boxes_only = true,
            "--wait" => self.panel_opts.wait = true,
            "--wait-new" => self.panel_opts.wait_new = true,
            "--follow" => self.panel_opts.follow = true,
            "--after" => {
                self.panel_opts.after_ms =
                    Some(parse_epoch_ms(&cursor.require_value("--after")?, USAGE)?);
            }
            "--exclude-session" => {
                self.panel_opts
                    .exclude_sessions
                    .push(cursor.require_non_empty_raw("--exclude-session")?);
            }
            "--tmux-auto-resize" => self.panel_opts.tmux_auto_resize = true,
            "--tmux-pane" => {
                self.panel_opts.tmux_pane = Some(cursor.require_non_empty_raw("--tmux-pane")?);
            }
            "--tmux-agent-pane" => {
                self.panel_opts.tmux_agent_pane =
                    Some(cursor.require_non_empty_raw("--tmux-agent-pane")?);
            }
            "--log-lines" => {
                self.panel_opts.log_lines = Some(cursor.require_positive_u16("--log-lines")?);
            }
            "--watch-pid" => {
                self.panel_opts.watch_pid = Some(cursor.require_positive_u32("--watch-pid")?);
            }
            _ => return Ok(false),
        }
        self.panel_option.get_or_insert_with(|| flag.to_owned());
        Ok(true)
    }

    fn apply_headless_flag<I: Iterator<Item = String>>(
        &mut self,
        flag: &str,
        cursor: &mut ArgCursor<I>,
    ) -> Result<bool, String> {
        match flag {
            "--duration" => self.config.duration = seconds(&cursor.require_value("--duration")?)?,
            "--interval" => {
                self.config.interval = milliseconds(&cursor.require_value("--interval")?)?;
            }
            "--no-recompute" => self.config.recalculate = false,
            "--quiet" => self.config.per_round = false,
            _ => return Ok(false),
        }
        self.headless_option.get_or_insert_with(|| flag.to_owned());
        Ok(true)
    }

    fn apply_token<I: Iterator<Item = String>>(
        &mut self,
        flag: &str,
        cursor: &mut ArgCursor<I>,
    ) -> Result<MainTokenResult, String> {
        match flag {
            "-h" | "--help" => return Ok(MainTokenResult::Help),
            "--version" => return Ok(MainTokenResult::Version),
            "--auto" => self.auto = true,
            "--source" => self.source = parse_source(&cursor.require_value("--source")?)?,
            "--file" => {
                self.request.file = Some(PathBuf::from(cursor.require_value("--file")?));
                self.explicit_target.get_or_insert("--file");
            }
            "--session" => {
                self.request.session = Some(cursor.require_value("--session")?);
                self.explicit_target.get_or_insert("--session");
            }
            "--project" => {
                self.request.project = Some(PathBuf::from(cursor.require_value("--project")?));
            }
            "--root" => self.root = Some(PathBuf::from(cursor.require_value("--root")?)),
            "--headless" => self.headless_mode = true,
            _ if self.apply_panel_flag(flag, cursor)? => {}
            _ if self.apply_headless_flag(flag, cursor)? => {}
            target if !target.starts_with('-') => {
                if Path::new(target).is_file() {
                    self.request.file = Some(PathBuf::from(target));
                } else {
                    self.request.session = Some(target.to_owned());
                }
                self.explicit_target.get_or_insert("a positional TARGET");
            }
            other => return Err(cursor.err(format!("unknown argument: {other}"))),
        }
        Ok(MainTokenResult::Continue)
    }

    fn finish(self) -> Result<Command, String> {
        if let (true, Some(conflict)) = (self.auto, self.explicit_target) {
            return Err(format!(
                "--auto cannot be combined with {conflict}\n{USAGE}"
            ));
        }
        if let (true, Some(conflict)) = (self.panel_opts.wait_new, self.explicit_target) {
            return Err(format!(
                "--wait-new cannot be combined with {conflict}\n{USAGE}"
            ));
        }
        if self.panel_opts.logs && self.panel_opts.boxes_only {
            return Err(format!(
                "--logs cannot be combined with --boxes-only\n{USAGE}"
            ));
        }
        let target = Target {
            request: self.request,
            root: self.root,
            source: self.source,
            auto: self.auto,
        };
        if self.headless_mode {
            if let Some(opt) = self.panel_option {
                return Err(format!("{opt} only applies to the panel\n{USAGE}"));
            }
            return Ok(Command::Headless(target, self.config));
        }
        match self.headless_option {
            Some(option) => Err(format!("{option} only applies with --headless\n{USAGE}")),
            None => Ok(Command::Panel(target, self.panel_opts)),
        }
    }
}

/// Interprets the arguments (without the program name). The error is the full
/// message, already with the usage summary.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    match args.peek().map(String::as_str) {
        Some("install") => {
            let _ = args.next();
            return memory::parse_install(args);
        }
        Some("uninstall") => {
            let _ = args.next();
            return memory::parse_uninstall(args);
        }
        Some("launch") => {
            let _ = args.next();
            return launch::parse_launch(args, current_dir);
        }
        Some("mcp") => {
            let _ = args.next();
            return memory::parse_mcp(args, current_dir);
        }
        Some("memory") => {
            let _ = args.next();
            return memory::parse_memory(args, current_dir);
        }
        Some("tmux-toggle") => {
            let _ = args.next();
            return tmux::parse_tmux_toggle(args);
        }
        Some("tmux-popup") => {
            let _ = args.next();
            return tmux::parse_tmux_popup(args);
        }
        Some("tmux-term") => {
            let _ = args.next();
            return tmux::parse_tmux_term(args);
        }
        Some("tmux-open") => {
            let _ = args.next();
            return tmux::parse_tmux_open(args);
        }
        Some("tmux-status") => {
            let _ = args.next();
            return tmux::parse_tmux_status(args, current_dir);
        }
        Some("monitor") => {
            let _ = args.next();
        }
        _ => {}
    }

    let mut cursor = ArgCursor::new(args, USAGE);
    let mut parser = MainParser::new(current_dir);
    while let Some(flag) = cursor.next_arg() {
        match parser.apply_token(&flag, &mut cursor)? {
            MainTokenResult::Continue => {}
            MainTokenResult::Help => return Ok(Command::Help),
            MainTokenResult::Version => return Ok(Command::Version),
        }
    }
    parser.finish()
}

pub(super) fn parse_positive_usize(flag: &str, text: &str, usage: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid {flag}: {text} (expected positive integer)\n{usage}"))
}

pub(super) fn parse_positive_u16(flag: &str, text: &str, usage: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid {flag}: {text} (expected positive integer)\n{usage}"))
}

fn parse_positive_u32(flag: &str, text: &str, usage: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid {flag}: {text} (expected positive integer)\n{usage}"))
}

fn parse_epoch_ms(text: &str, usage: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .ok()
        .filter(|ms| *ms >= 0)
        .ok_or_else(|| format!("invalid --after: {text} (expected non-negative epoch ms)\n{usage}"))
}

fn parse_source(text: &str) -> Result<SourceChoice, String> {
    match text {
        "auto" => Ok(SourceChoice::Auto),
        "claude" => Ok(SourceChoice::Claude),
        "antigravity" => Ok(SourceChoice::Antigravity),
        "opencode" => Ok(SourceChoice::OpenCode),
        "codex" => Ok(SourceChoice::Codex),
        other => Err(format!(
            "invalid source: {other} (expected auto, claude, antigravity, opencode, or codex)\n{USAGE}"
        )),
    }
}

fn seconds(text: &str) -> Result<Duration, String> {
    text.parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("invalid duration: {text}\n{USAGE}"))
}

fn milliseconds(text: &str) -> Result<Duration, String> {
    text.parse::<u64>()
        .ok()
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .ok_or_else(|| format!("invalid interval: {text}\n{USAGE}"))
}
