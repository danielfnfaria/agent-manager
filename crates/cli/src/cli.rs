//! `agent-manager` command line (14.1): argument parsing and help text. Pure
//! function: does not read the environment nor touch disk, so the unit tests
//! cover everything without spawning a process.

use crate::memory_cli::{
    HandoffCommand, HookCommand, InstallMemoryCliOptions, McpOptions, MemoryCommand,
    UninstallMemoryCliOptions,
};
use memory::{
    DEFAULT_ANALYTICS_DAYS, DEFAULT_BRIEF_MAX_CHARS, InstallAgent, Kind, Scope, SearchScope,
};
use memory_web::DEFAULT_WEB_PORT;
use monitor::discovery::{Request, SourceChoice};
use monitor::headless;
use monitor::tui::config::{DEFAULT_FRAME_RATE, MAX_FRAME_RATE, MIN_FRAME_RATE};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NAME: &str = "agent-manager";

/// Usage summary: goes to `stderr` along with the argument error (code 2).
pub const USAGE: &str = "usage: agent-manager [monitor] [--auto] [--source auto|claude|antigravity|opencode] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]\n       agent-manager install memory [--agent all|claude|agy|antigravity|opencode] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]\n       agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]\n       agent-manager launch [OPTIONS] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]\n       agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]\n       agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|path|web|handoff|hook> [OPTIONS]\n       agent-manager tmux-toggle [PANE_ID]\n       agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]\n       agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]\n       agent-manager --headless [--auto] [--source auto|claude|antigravity|opencode] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]\n       agent-manager --help | --version";

pub const INSTALL_USAGE: &str = "usage: agent-manager install memory [--agent all|claude|agy|antigravity|opencode] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]";

pub const UNINSTALL_USAGE: &str = "usage: agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]";

pub const LAUNCH_USAGE: &str = "usage: agent-manager launch [-H|--height N] [--no-auto-resize] [--no-follow] [--boxes-only] [-w|--new-window] [--in-place|--here] [--toggle-key KEY | --no-toggle-key] [--popup-key KEY | --no-popup-key] [--term-key KEY | --no-term-key] [--status-key KEY | --no-status-key] [--session-name NAME] [--log-lines N] [--tmux-status | --no-tmux-status] [--memory | --no-memory] [--vault DIR] [--dry-run] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]";

pub const MCP_USAGE: &str =
    "usage: agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]";

pub const MEMORY_USAGE: &str = "usage: agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|path|web|handoff|hook> [OPTIONS]";

pub const TMUX_TOGGLE_USAGE: &str = "usage: agent-manager tmux-toggle [PANE_ID]";

pub const TMUX_POPUP_USAGE: &str =
    "usage: agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]";

pub const TMUX_STATUS_USAGE: &str = "usage: agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]";

/// Default number of visible log lines in the tmux footer.
pub const DEFAULT_LAUNCH_LOG_LINES: u16 = 5;
/// Default floating popup dimensions for `agent-manager tmux-popup`.
pub const DEFAULT_POPUP_WIDTH: &str = "85%";
pub const DEFAULT_POPUP_HEIGHT: &str = "55%";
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
}

impl LaunchAgent {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "agy" | "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    /// Executable name searched in `PATH`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
        }
    }

    /// `--source` value passed to the spawned footer monitor.
    pub const fn source_flag(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
        }
    }

    pub const fn source_choice(self) -> SourceChoice {
        match self {
            Self::Claude => SourceChoice::Claude,
            Self::Antigravity => SourceChoice::Antigravity,
            Self::OpenCode => SourceChoice::OpenCode,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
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

pub fn help_text() -> String {
    format!(
        "agent-manager {version}: read-only terminal panel for a Claude Code,\n\
         Antigravity CLI, or OpenCode session and its sub-agents.\n\
         \n\
         {USAGE}\n\
         \n\
         Subcommands:\n\
         \x20 install memory [OPTS]  register the stdio `agent-memory` MCP server and routing rules in\n\
         \x20                        Claude Code, Antigravity CLI, and OpenCode user config files\n\
         \x20                        (run `agent-manager install --help` for options)\n\
         \x20 uninstall memory [OPTS] remove the `agent-memory` MCP entry and managed routing rules\n\
         \x20                        from user agent config files (preserving all other settings)\n\
         \x20 launch <agent>         launch claude, agy (antigravity), or opencode in tmux with a\n\
         \x20                        footer split running agent-manager attached to that session\n\
         \x20                        (run `agent-manager launch --help` for launch options)\n\
         \x20 mcp [OPTIONS]          run the local stdio MCP memory server (JSON-RPC 2.0)\n\
         \x20                        (run `agent-manager mcp --help` for MCP options)\n\
         \x20 memory <subcommand>    inspect and manage the curated local Markdown memory vault\n\
         \x20                        (run `agent-manager memory --help` for memory subcommands)\n\
         \x20 tmux-toggle [PANE_ID]  toggle the agent-manager tmux footer split for PANE_ID\n\
         \x20                        (defaults to the active tmux pane; bound to prefix + a by launch)\n\
         \x20 tmux-popup [OPTIONS]   open a floating tmux popup in boxes-only agent flow mode\n\
         \x20                        (press `b` inside to toggle logs; bound to prefix + A / Ctrl+b Shift+a by launch)\n\
         \x20 tmux-status [OPTIONS]  print a compact Fluxo B agent flow widget for tmux status-right\n\
         \x20                        (enabled automatically by launch; toggle status bar with prefix + b)\n\
         \n\
         TARGET (optional): path of a .jsonl transcript / opencode.db, or a session identifier.\n\
         Without a target, observes the most recent session of the current directory.\n\
         \n\
         Target options:\n\
         \x20 --auto          automatically detect the active source and best matching session for\n\
         \x20                 the current directory (or --project) and attach immediately\n\
         \x20 --source KIND   session source: auto (default), claude, antigravity, or opencode\n\
         \x20 --file PATH     .jsonl transcript or opencode.db to observe\n\
         \x20 --session ID    session identifier\n\
         \x20 --project DIR   working path of the project (its most recent session)\n\
         \x20 --root DIR      data directory (default: $HOME/.claude, $HOME/.gemini/antigravity-cli, $HOME/.local/share/opencode); only read\n\
         \n\
         Panel & waiting options:\n\
         \x20 --logs                 start with the event log visible (barless log view)\n\
         \x20 --boxes-only           start in compact boxes-only view (overrides config.toml)\n\
         \x20 --log-lines N          target visible log lines when auto-resizing (default {launch_log_lines})\n\
         \x20 --wait                 wait for the target session to appear on disk instead of exiting\n\
         \x20 --wait-new             wait for a new/updated project session after --after\n\
         \x20 --follow               auto-reattach when a new session appears in the same project (e.g. /clear or /new)\n\
         \x20 --after EPOCH_MS       launch timestamp filter in Unix epoch milliseconds (with --wait-new)\n\
         \x20 --exclude-session ID   session ID to ignore in --wait-new (repeatable)\n\
         \x20 --tmux-auto-resize       dynamically resize the tmux footer pane to fit content\n\
         \x20 --tmux-pane PANE_ID      explicit tmux pane ID to resize (defaults to $TMUX_PANE)\n\
         \x20 --tmux-agent-pane ID     partner agent tmux pane ID for column-scoped auto-resizing\n\
         \x20 --watch-pid PID          exit cleanly when the watched process exits\n\
         \n\
         Headless mode (no panel; prints a summary per round and the CPU measurement):\n\
         \x20 --headless          enables headless mode\n\
         \x20 --duration S        observation duration, in seconds (default 10)\n\
         \x20 --interval MS       polling interval, in milliseconds (default 200)\n\
         \x20 --no-recompute     skips the derived state, to measure the cost of recalculation\n\
         \x20 --quiet        only the final summary\n\
         \n\
         Panel measurement:\n\
         \x20 --stats      on exit, after restoring the terminal, prints to stderr a\n\
         \x20                    line with the panel's average CPU (percentage of one core, from\n\
         \x20                    getrusage ÷ wall time), the window in seconds and the draws\n\
         \x20                    per regime (busy and idle). Does not count the initial load; without\n\
         \x20                    the option, nothing is printed.\n\
         \n\
         Other:\n\
         \x20 -h, --help          shows this help\n\
         \x20 --version           shows the version\n\
         \n\
         Panel shortcuts (no other key does anything; the panel sends nothing to the session):\n\
         \x20 q, Esc, Ctrl+C     quits\n\
         \x20 p                  pauses or resumes the log scrolling\n\
         \x20 b                  toggles boxes-only view (default on; hides logs, centers vertically)\n\
         \x20 l                  toggles session name on the top border (default on)\n\
         \x20 a, s, d            aligns boxes left, center, or right\n\
         \x20 ?                  shows or hides the shortcuts help\n\
         \n\
         Title bar: `cpu N.N%` is the cost of the observer itself, as a percentage of one\n\
         core (100% = one whole core); `cpu unknown` when the measurement does not exist.\n\
         \n\
         The panel requires an interactive terminal; without one, it refuses to open (use --headless).\n\
         \n\
         Configuration (optional): <configuration directory>/agent-manager/config.toml, where the\n\
         directory is $XDG_CONFIG_HOME, or $HOME/.config if it is not set.\n\
         \x20 frame_rate = N     animation frames per second, from {min} to {max}; default {default}.\n\
         \x20                    Limits only the animation: new data appears without waiting for the frame.\n\
         \x20 [view]             initial view: boxes_only = true, align = \"left\"|\"center\"|\"right\",\n\
         \x20                    border_info = true, bars = false.\n\
         \x20 [memory]           launch memory defaults: enabled_by_default = false,\n\
         \x20                    vault_dir = \"/path/to/vault\".\n\
         \x20 theme = \"name\"     active theme, defined in [themes.name]\n\
         \x20 [themes.name]      colors: text, background, border, opus, sonnet, haiku, gemini_pro,\n\
         \x20                    gemini_flash, gemini, unknown, running, done, error, arrow, session,\n\
         \x20                    effort, dim, bar_background, bar_claude, bar_antigravity, bar_opencode, bar_text.\n\
         \x20                    Without a theme, the panel inherits the terminal's colors (the title\n\
         \x20                    bar uses magenta for Claude, blue for Gemini/Antigravity, green for\n\
         \x20                    OpenCode, and the status bar uses black). For an exact shade, declare it:\n\
         \x20                    bar_background = \"#232330\" (hexadecimal is accepted).\n",
        version = env!("CARGO_PKG_VERSION"),
        min = MIN_FRAME_RATE,
        max = MAX_FRAME_RATE,
        default = DEFAULT_FRAME_RATE,
        launch_log_lines = DEFAULT_LAUNCH_LOG_LINES,
    )
}

pub fn install_help_text() -> String {
    format!(
        "agent-manager install memory: register the local stdio `agent-memory` MCP server,\n\
         unrestricted tool allowlist permissions, and managed routing instructions in\n\
         user-level agent configuration files.\n\
         \n\
         {INSTALL_USAGE}\n\
         \n\
         Target files (merged safely without overwriting unrelated settings):\n\
         \x20 claude    ~/.claude.json (mcpServers.agent-memory)\n\
         \x20           + ~/.claude/settings.json (permissions.allow + passive SessionStart/UserPromptSubmit/PostToolUse/Stop/PreCompact/SessionEnd hooks)\n\
         \x20           + ~/.claude/CLAUDE.md\n\
         \x20 agy       ~/.gemini/config/mcp_config.json (mcpServers.agent-memory)\n\
         \x20           + ~/.gemini/antigravity-cli/settings.json (permissions.allow += mcp(agent-memory/*))\n\
         \x20           + ~/.gemini/config/plugins/agent-memory/{{plugin.json,hooks.json,rules/AGENTS.md}}\n\
         \x20 opencode  $XDG_CONFIG_HOME/opencode/opencode.json (mcp.agent-memory + permission.agent-memory_*=allow)\n\
         \x20           + AGENTS.md\n\
         \n\
         Options:\n\
         \x20 --agent LIST      target agent(s): all (default), claude, agy, antigravity, opencode\n\
         \x20                   (repeatable or comma-separated)\n\
         \x20 --vault DIR       bake an explicit `--vault DIR` into the MCP/hook command arguments\n\
         \x20 --bin PATH        explicit path to the `agent-manager` binary (default: current exe)\n\
         \x20 --no-rules        do not write managed routing rules (CLAUDE.md / AGENTS.md)\n\
         \x20 --no-permissions  do not add unrestricted MCP tool allowlist entries\n\
         \x20 --no-hooks        do not register passive lifecycle hooks (SessionStart, prompt, PostToolUse, Stop/PreCompact/SessionEnd)\n\
         \x20 --dry-run         preview planned file changes without modifying any files\n\
         \x20 -h, --help        show this help\n\
         \n\
         Examples:\n\
         \x20 agent-manager install memory\n\
         \x20 agent-manager install memory --agent agy\n\
         \x20 agent-manager install memory --agent claude,opencode --dry-run\n"
    )
}

pub fn uninstall_help_text() -> String {
    format!(
        "agent-manager uninstall memory: remove the `agent-memory` stdio MCP entry,\n\
         tool allowlist permissions, and managed routing rules from user-level agent\n\
         configuration files.\n\
         \n\
         {UNINSTALL_USAGE}\n\
         \n\
         Options:\n\
         \x20 --agent LIST      target agent(s): all (default), claude, agy, antigravity, opencode\n\
         \x20                   (repeatable or comma-separated)\n\
         \x20 --no-rules        leave managed routing rules untouched\n\
         \x20 --no-permissions  leave MCP tool allowlist entries untouched\n\
         \x20 --no-hooks        leave passive lifecycle hooks untouched\n\
         \x20 --dry-run         preview planned file changes without modifying any files\n\
         \x20 -h, --help        show this help\n\
         \n\
         Examples:\n\
         \x20 agent-manager uninstall memory\n\
         \x20 agent-manager uninstall memory --agent agy --dry-run\n"
    )
}

pub fn launch_help_text() -> String {
    format!(
        "agent-manager launch: open Claude Code, Antigravity CLI (agy), or OpenCode\n\
         inside tmux with a compact footer split running agent-manager attached to that session.\n\
         \n\
         {LAUNCH_USAGE}\n\
         \n\
         Agents:\n\
         \x20 claude               Claude Code CLI (`claude`)\n\
         \x20 agy, antigravity     Antigravity CLI (`agy`)\n\
         \x20 opencode             OpenCode CLI (`opencode`)\n\
         \n\
         Launch options (must appear before <agent>; everything after <agent> is forwarded):\n\
         \x20 -H, --height N       fixed footer height in lines (disables dynamic auto-resize)\n\
         \x20 --no-auto-resize     keep footer at a fixed height instead of auto-fitting content\n\
         \x20 --no-follow          stay pinned to the initial session instead of auto-following /clear or new conversations\n\
         \x20 --boxes-only         start the footer in compact boxes-only mode (logs hidden)\n\
         \x20 -w, --new-window     inside tmux, open a new window instead of splitting the current pane\n\
         \x20 --in-place, --here   inside tmux, split the current pane (default inside tmux)\n\
         \x20 --toggle-key KEY     tmux prefix key to toggle the footer split (default: a -> Ctrl+b then a)\n\
         \x20 --no-toggle-key      do not register a tmux prefix keybinding to toggle the footer\n\
         \x20 --popup-key KEY      tmux prefix key to open the floating agent-flow popup (default: A -> Ctrl+b then Shift+a)\n\
         \x20 --no-popup-key       do not register a tmux prefix keybinding for the floating popup\n\
         \x20 --term-key KEY       tmux prefix key to open a floating shell terminal popup (default: t -> Ctrl+b then t)\n\
         \x20 --no-term-key        do not register a tmux prefix keybinding for the floating terminal popup\n\
         \x20 --status-key KEY     tmux prefix key to toggle the tmux status bar (default: b -> Ctrl+b then b)\n\
         \x20 --no-status-key      do not register a tmux prefix keybinding to toggle the status bar\n\
         \x20 --session-name NAME  custom tmux session (outside tmux) or window (inside tmux) name\n\
         \x20 --log-lines N        target visible log lines in the footer (default {DEFAULT_LAUNCH_LOG_LINES})\n\
         \x20 --tmux-status        enable the tmux status bar with the live agent widget (default)\n\
         \x20 --no-tmux-status     start with the tmux status bar hidden (standalone) / untouched (inside tmux)\n\
         \x20 --memory             enable ephemeral per-execution MCP memory injection for this launch\n\
         \x20 --no-memory          disable memory injection even if `[memory].enabled_by_default = true`\n\
         \x20 --vault DIR          override the memory vault directory for this launch\n\
         \x20 --dry-run            print the planned tmux & agent commands without executing\n\
         \x20 -h, --help           show this help\n\
         \n\
         Tmux shortcuts registered automatically by launch (default tmux prefix is Ctrl+b):\n\
         \x20 prefix + a           toggle the bottom footer pane on/off\n\
         \x20 prefix + A           open the floating agent-flow popup (Shift+a; press `b` inside for logs, `q`/`Esc` to close)\n\
         \x20 prefix + t           open a floating shell terminal popup in the pane directory (`exit` or `Ctrl+d` to close)\n\
         \x20 prefix + b           toggle the tmux status bar on/off\n\
         \n\
         Examples:\n\
         \x20 agent-manager launch claude\n\
         \x20 agent-manager launch agy --model gemini-4-neon-high\n\
         \x20 agent-manager launch --height 12 claude -- --resume <session-id>\n\
         \x20 agent-manager launch -w opencode\n\
         \x20 agent-manager launch --toggle-key M-m claude\n"
    )
}

pub fn mcp_help_text() -> String {
    format!(
        "agent-manager mcp: run the local stdio MCP memory server (JSON-RPC 2.0 over stdin/stdout).\n\
         \n\
         {MCP_USAGE}\n\
         \n\
         Options:\n\
         \x20 --project DIR        project directory used to resolve project scope (default: cwd)\n\
         \x20 --vault DIR          override the memory vault directory\n\
         \x20 --require-env VAR    expose tools only when environment variable VAR is set and non-empty\n\
         \x20 --agent NAME         agent label recorded in usage telemetry (claude, agy, opencode, etc.)\n\
         \x20 -h, --help           show this help\n\
         \n\
         Exposed tools: memory_brief, memory_search, memory_read, memory_write, memory_handoff.\n\
         Alias: `agent-manager memory mcp [OPTIONS]`.\n"
    )
}

pub fn memory_help_text() -> String {
    format!(
        "agent-manager memory: inspect and manage the curated local Markdown memory vault.\n\
         \n\
         {MEMORY_USAGE}\n\
         \n\
         Subcommands:\n\
         \x20 mcp [--project DIR] [--vault DIR] [--require-env VAR]\n\
         \x20     run the local stdio MCP server (alias for `agent-manager mcp`)\n\
         \x20 brief [--project DIR] [--vault DIR] [--max-chars N]\n\
         \x20     compile and print the deterministic session briefing (default {DEFAULT_BRIEF_MAX_CHARS} chars)\n\
         \x20 search [--project DIR] [--vault DIR] [--scope all|project|global] [--limit N] <QUERY...>\n\
         \x20     run hybrid FTS5 + tag/link search across memory pages (default limit {DEFAULT_MEMORY_SEARCH_LIMIT})\n\
         \x20 read [--project DIR] [--vault DIR] <REF>\n\
         \x20     print the full rendered Markdown of a page reference\n\
         \x20 write [--project DIR] [--vault DIR] [--scope project|global]\n\
         \x20       --kind KIND --slug SLUG --title TITLE --summary SUMMARY\n\
         \x20       [--body TEXT | --body-stdin] [--tag TAG]... [--link LINK]... [--expires-at DATE]\n\
         \x20     create or update a curated memory page and print its canonical reference\n\
         \x20 delete [--project DIR] [--vault DIR] <REF>\n\
         \x20     delete a memory page by reference\n\
         \x20 list [--project DIR] [--vault DIR] [--scope all|project|global]\n\
         \x20     list curated pages in the project and/or global scope\n\
         \x20 reindex [--project DIR] [--vault DIR] [--all]\n\
         \x20     rebuild the SQLite FTS5 index from Markdown files on disk\n\
         \x20 path [--project DIR] [--vault DIR]\n\
         \x20     print resolved vault, project_id, project_dir, and global_dir paths\n\
         \x20 web [--project DIR] [--vault DIR] [--port N] [--open] [--days N]\n\
         \x20     start the read-only loopback (127.0.0.1) memory & effective-usage web UI (default port {DEFAULT_WEB_PORT})\n\
         \x20 handoff create [--project DIR] [--vault DIR] --title TITLE --summary SUMMARY\n\
         \x20                [--next STEP]... [--file PATH]... [--from-agent AGENT]\n\
         \x20     create a pending inter-agent handoff\n\
         \x20 handoff accept [--project DIR] [--vault DIR] [ID]\n\
         \x20     mark the specified (or latest pending) handoff as accepted\n\
         \x20 handoff cancel [--project DIR] [--vault DIR] [ID]\n\
         \x20     mark the specified (or latest pending) handoff as cancelled\n\
         \x20 handoff list [--project DIR] [--vault DIR] [--all]\n\
         \x20     list pending (or all with --all) handoffs for the project\n\
         \x20 hook session-start --agent <claude|agy> [--vault DIR] [--max-chars N]\n\
         \x20     passive SessionStart hook: reads hook JSON from stdin and prints briefing injection JSON\n\
         \x20 hook prompt --agent <claude|agy> [--vault DIR] [--max-chars N]\n\
         \x20     passive UserPromptSubmit / PreInvocation hook: detects durable preferences and injects contextual vault recall\n\
         \x20 hook tool-use --agent <claude|agy> [--vault DIR]\n\
         \x20     passive PostToolUse hook: records redacted, size-bounded tool inputs/outputs into isolated per-session checkpoint\n\
         \x20 hook capture --agent <claude|agy> [--event stop|pre-compact|session-end] [--vault DIR]\n\
         \x20     passive Stop/PreCompact/SessionEnd hook: updates isolated per-session checkpoint\n"
    )
}

pub fn tmux_popup_help_text() -> String {
    format!(
        "agent-manager tmux-popup: open a floating tmux popup showing the live agent flow\n\
         (`--boxes-only` by default; press `b` inside the popup to toggle the event log,\n\
         or `q`/`Esc` to close without disturbing the pane layout).\n\
         \n\
         {TMUX_POPUP_USAGE}\n\
         \n\
         Options:\n\
         \x20 -W, --width W        popup width in columns or percent (default {DEFAULT_POPUP_WIDTH})\n\
         \x20 -H, --height H       popup height in rows or percent (default {DEFAULT_POPUP_HEIGHT})\n\
         \x20 -c, --client CLIENT  target tmux client (e.g. `#{{client_name}}` from a keybinding)\n\
         \x20 -h, --help           show this help\n\
         \n\
         ~/.tmux.conf example:\n\
         \x20 bind-key A run-shell -b 'agent-manager tmux-popup -c \"#{{client_name}}\" \"#{{pane_id}}\"'\n"
    )
}

pub fn tmux_status_help_text() -> String {
    format!(
        "agent-manager tmux-status: print a compact, read-only Fluxo B agent flow,\n\
         session token count, and curated memory status widget for the tmux status bar\n\
         (e.g. `agy ◉┈●●○ · 42.3k tok │ mem ✓ · ↓3 ↑1 · 15 notes ⚑1`),\n\
         printing nothing when no session exists for the target project.\n\
         \n\
         {TMUX_STATUS_USAGE}\n\
         \n\
         Glyphs (shape always carries state; color reinforces it):\n\
         \x20 ◉  main session busy        ●  sub-agent running\n\
         \x20 ○  main idle / sub-agent done\n\
         \x20 ✕  sub-agent interrupted    ?  sub-agent unknown\n\
         \x20 ┈  delegation connector between tree depths\n\
         \x20 ✓  session memory brief ran ↓N memory reads/searches  ↑N memory writes\n\
         \x20 ⚑  pending project memory handoffs\n\
         \n\
         Options:\n\
         \x20 --pane PANE_ID       tmux pane ID (reads launch binding, memory flag, or pane_current_path)\n\
         \x20 --project DIR        project directory to inspect (defaults to pane path or cwd)\n\
         \x20 --source KIND        session source: auto (default), claude, antigravity, or opencode\n\
         \x20 --root DIR           override data root directory (read-only)\n\
         \x20 --vault DIR          override memory vault directory (read-only)\n\
         \x20 --color MODE         dot coloring: state (default), model, or none\n\
         \x20 --max-dots N         maximum sub-agent dots before `+N` overflow (default {DEFAULT_STATUS_MAX_DOTS})\n\
         \x20 --no-session         omit session token count\n\
         \x20 --no-memory          omit memory vault and session memory usage summary\n\
         \x20 -h, --help           show this help\n\
         \n\
         ~/.tmux.conf example:\n\
         \x20 set -g status-interval 2\n\
         \x20 set -ag status-right ' #(agent-manager tmux-status --pane \"#{{pane_id}}\" --project \"#{{pane_current_path}}\") '\n"
    )
}

pub fn version_text() -> String {
    format!("{NAME} {}", env!("CARGO_PKG_VERSION"))
}

/// Interprets the arguments (without the program name). The error is the full
/// message, already with the usage summary.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    if args.peek().map(String::as_str) == Some("install") {
        let _ = args.next();
        return parse_install(args);
    }
    if args.peek().map(String::as_str) == Some("uninstall") {
        let _ = args.next();
        return parse_uninstall(args);
    }
    if args.peek().map(String::as_str) == Some("launch") {
        let _ = args.next();
        return parse_launch(args, current_dir);
    }
    if args.peek().map(String::as_str) == Some("mcp") {
        let _ = args.next();
        return parse_mcp(args, current_dir);
    }
    if args.peek().map(String::as_str) == Some("memory") {
        let _ = args.next();
        return parse_memory(args, current_dir);
    }
    if args.peek().map(String::as_str) == Some("tmux-toggle") {
        let _ = args.next();
        return parse_tmux_toggle(args);
    }
    if args.peek().map(String::as_str) == Some("tmux-popup") {
        let _ = args.next();
        return parse_tmux_popup(args);
    }
    if args.peek().map(String::as_str) == Some("tmux-status") {
        let _ = args.next();
        return parse_tmux_status(args, current_dir);
    }
    if args.peek().map(String::as_str) == Some("monitor") {
        let _ = args.next();
    }

    let mut request = Request {
        current_dir,
        ..Request::default()
    };
    let mut root = None;
    let mut source = SourceChoice::Auto;
    let mut auto = false;
    let mut explicit_target: Option<&'static str> = None;
    let mut headless_mode = false;
    let mut panel_opts = PanelOptions::default();
    let mut panel_option: Option<String> = None;
    let mut config = headless::Config::defaults(Duration::from_secs(10));
    let mut headless_option: Option<String> = None;
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{flag} requires a value\n{USAGE}"))
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--version" => return Ok(Command::Version),
            "--auto" => auto = true,
            "--source" => source = parse_source(&value()?)?,
            "--file" => {
                request.file = Some(PathBuf::from(value()?));
                explicit_target.get_or_insert("--file");
            }
            "--session" => {
                request.session = Some(value()?);
                explicit_target.get_or_insert("--session");
            }
            "--project" => request.project = Some(PathBuf::from(value()?)),
            "--root" => root = Some(PathBuf::from(value()?)),
            "--headless" => headless_mode = true,
            "--stats" => {
                panel_opts.stats = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--logs" => {
                panel_opts.logs = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--boxes-only" => {
                panel_opts.boxes_only = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--wait" => {
                panel_opts.wait = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--wait-new" => {
                panel_opts.wait_new = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--follow" => {
                panel_opts.follow = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--after" => {
                panel_opts.after_ms = Some(parse_epoch_ms(&value()?, USAGE)?);
                panel_option.get_or_insert(flag.clone());
            }
            "--exclude-session" => {
                let id = value()?;
                if id.is_empty() {
                    return Err(format!("--exclude-session cannot be empty\n{USAGE}"));
                }
                panel_opts.exclude_sessions.push(id);
                panel_option.get_or_insert(flag.clone());
            }
            "--tmux-auto-resize" => {
                panel_opts.tmux_auto_resize = true;
                panel_option.get_or_insert(flag.clone());
            }
            "--tmux-pane" => {
                let pane = value()?;
                if pane.is_empty() {
                    return Err(format!("--tmux-pane cannot be empty\n{USAGE}"));
                }
                panel_opts.tmux_pane = Some(pane);
                panel_option.get_or_insert(flag.clone());
            }
            "--tmux-agent-pane" => {
                let pane = value()?;
                if pane.is_empty() {
                    return Err(format!("--tmux-agent-pane cannot be empty\n{USAGE}"));
                }
                panel_opts.tmux_agent_pane = Some(pane);
                panel_option.get_or_insert(flag.clone());
            }
            "--log-lines" => {
                panel_opts.log_lines = Some(parse_positive_u16("--log-lines", &value()?, USAGE)?);
                panel_option.get_or_insert(flag.clone());
            }
            "--watch-pid" => {
                panel_opts.watch_pid = Some(parse_positive_u32("--watch-pid", &value()?, USAGE)?);
                panel_option.get_or_insert(flag.clone());
            }
            "--duration" => {
                config.duration = seconds(&value()?)?;
                headless_option.get_or_insert(flag.clone());
            }
            "--interval" => {
                config.interval = milliseconds(&value()?)?;
                headless_option.get_or_insert(flag.clone());
            }
            "--no-recompute" => {
                config.recalculate = false;
                headless_option.get_or_insert(flag.clone());
            }
            "--quiet" => {
                config.per_round = false;
                headless_option.get_or_insert(flag.clone());
            }
            target if !target.starts_with('-') => {
                if Path::new(target).is_file() {
                    request.file = Some(PathBuf::from(target));
                } else {
                    request.session = Some(target.to_owned());
                }
                explicit_target.get_or_insert("a positional TARGET");
            }
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
    }
    if let (true, Some(conflict)) = (auto, explicit_target) {
        return Err(format!(
            "--auto cannot be combined with {conflict}\n{USAGE}"
        ));
    }
    if let (true, Some(conflict)) = (panel_opts.wait_new, explicit_target) {
        return Err(format!(
            "--wait-new cannot be combined with {conflict}\n{USAGE}"
        ));
    }
    if panel_opts.logs && panel_opts.boxes_only {
        return Err(format!(
            "--logs cannot be combined with --boxes-only\n{USAGE}"
        ));
    }
    let target = Target {
        request,
        root,
        source,
        auto,
    };
    if headless_mode {
        if let Some(opt) = panel_option {
            return Err(format!("{opt} only applies to the panel\n{USAGE}"));
        }
        return Ok(Command::Headless(target, config));
    }
    match headless_option {
        Some(option) => Err(format!("{option} only applies with --headless\n{USAGE}")),
        None => Ok(Command::Panel(target, panel_opts)),
    }
}

fn parse_tmux_toggle(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(first) = args.next() else {
        return Ok(Command::TmuxToggle(None));
    };
    if first == "-h" || first == "--help" {
        return Ok(Command::Help);
    }
    if first.starts_with('-') {
        return Err(format!(
            "unknown tmux-toggle option: {first}\n{TMUX_TOGGLE_USAGE}"
        ));
    }
    if first.trim().is_empty() {
        return Err(format!("pane ID cannot be empty\n{TMUX_TOGGLE_USAGE}"));
    }
    if let Some(extra) = args.next() {
        return Err(format!("unexpected argument: {extra}\n{TMUX_TOGGLE_USAGE}"));
    }
    Ok(Command::TmuxToggle(Some(first)))
}

fn parse_tmux_popup(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut pane_id: Option<String> = None;
    let mut client: Option<String> = None;
    let mut width = DEFAULT_POPUP_WIDTH.to_owned();
    let mut height = DEFAULT_POPUP_HEIGHT.to_owned();

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{TMUX_POPUP_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxPopupHelp),
            "-W" | "--width" => {
                let raw = value()?;
                validate_popup_dimension("--width", &raw)?;
                width = raw;
            }
            "-H" | "--height" => {
                let raw = value()?;
                validate_popup_dimension("--height", &raw)?;
                height = raw;
            }
            "-c" | "--client" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    client = Some(raw);
                }
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown tmux-popup option: {other}\n{TMUX_POPUP_USAGE}"
                ));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(format!("pane ID cannot be empty\n{TMUX_POPUP_USAGE}"));
                }
                if pane_id.is_some() {
                    return Err(format!(
                        "unexpected argument: {positional}\n{TMUX_POPUP_USAGE}"
                    ));
                }
                pane_id = Some(positional.to_owned());
            }
        }
    }

    Ok(Command::TmuxPopup(TmuxPopupOptions {
        pane_id,
        client,
        width,
        height,
    }))
}

fn validate_popup_dimension(flag: &str, text: &str) -> Result<(), String> {
    let digits = text.strip_suffix('%').unwrap_or(text);
    let parsed = digits.parse::<u16>().ok().filter(|n| *n > 0);
    let valid = match (parsed, text.ends_with('%')) {
        (Some(n), true) => n <= 100,
        (Some(_), false) => true,
        (None, _) => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid {flag}: {text} (expected positive integer or 1%..100%)\n{TMUX_POPUP_USAGE}"
        ))
    }
}

fn parse_tmux_status(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut pane_id: Option<String> = None;
    let mut project: Option<PathBuf> = None;
    let mut source = SourceChoice::Auto;
    let mut root: Option<PathBuf> = None;
    let mut vault: Option<PathBuf> = None;
    let mut color = StatusColorMode::State;
    let mut max_dots = DEFAULT_STATUS_MAX_DOTS;
    let mut show_session = true;
    let mut show_memory = true;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{TMUX_STATUS_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxStatusHelp),
            "--pane" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    pane_id = Some(raw);
                }
            }
            "--project" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    project = Some(PathBuf::from(raw));
                }
            }
            "--source" => {
                source = parse_source_with_usage(&value()?, TMUX_STATUS_USAGE)?;
            }
            "--root" => {
                root = Some(PathBuf::from(value()?));
            }
            "--vault" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    vault = Some(PathBuf::from(raw));
                }
            }
            "--color" => {
                color = parse_status_color(&value()?)?;
            }
            "--max-dots" => {
                max_dots = parse_positive_u16("--max-dots", &value()?, TMUX_STATUS_USAGE)? as usize;
            }
            "--no-session" => {
                show_session = false;
            }
            "--no-memory" => {
                show_memory = false;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown tmux-status option: {other}\n{TMUX_STATUS_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{TMUX_STATUS_USAGE}"));
            }
        }
    }

    Ok(Command::TmuxStatus(TmuxStatusOptions {
        pane_id,
        project,
        current_dir,
        source,
        root,
        vault,
        color,
        max_dots,
        show_session,
        show_memory,
    }))
}

fn parse_status_color(text: &str) -> Result<StatusColorMode, String> {
    match text {
        "state" => Ok(StatusColorMode::State),
        "model" => Ok(StatusColorMode::Model),
        "none" => Ok(StatusColorMode::None),
        _ => Err(format!(
            "invalid --color: {text} (expected state, model, or none)\n{TMUX_STATUS_USAGE}"
        )),
    }
}

fn parse_source_with_usage(text: &str, usage: &str) -> Result<SourceChoice, String> {
    match text {
        "auto" => Ok(SourceChoice::Auto),
        "claude" => Ok(SourceChoice::Claude),
        "antigravity" | "agy" => Ok(SourceChoice::Antigravity),
        "opencode" => Ok(SourceChoice::OpenCode),
        _ => Err(format!(
            "invalid --source: {text} (expected auto, claude, antigravity, or opencode)\n{usage}"
        )),
    }
}

fn parse_launch(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut height: Option<u16> = None;
    let mut auto_resize = true;
    let mut no_follow = false;
    let mut boxes_only = false;
    let mut in_place = false;
    let mut new_window = false;
    let mut toggle_key: Option<String> = None;
    let mut no_toggle_key = false;
    let mut popup_key: Option<String> = None;
    let mut no_popup_key = false;
    let mut term_key: Option<String> = None;
    let mut no_term_key = false;
    let mut status_key: Option<String> = None;
    let mut no_status_key = false;
    let mut session_name: Option<String> = None;
    let mut log_lines: u16 = DEFAULT_LAUNCH_LOG_LINES;
    let mut explicit_tmux_status = false;
    let mut no_tmux_status = false;
    let mut enable_memory = false;
    let mut disable_memory = false;
    let mut vault: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut agent: Option<LaunchAgent> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{LAUNCH_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::LaunchHelp),
            "-H" | "--height" => {
                let n = parse_positive_u16("--height", &value()?, LAUNCH_USAGE)?;
                height = Some(n);
                auto_resize = false;
            }
            "--no-auto-resize" => auto_resize = false,
            "--no-follow" => no_follow = true,
            "--boxes-only" => boxes_only = true,
            "--in-place" | "--here" => in_place = true,
            "-w" | "--new-window" => new_window = true,
            "--toggle-key" => {
                let key = value()?;
                if key.trim().is_empty() {
                    return Err(format!("--toggle-key cannot be empty\n{LAUNCH_USAGE}"));
                }
                toggle_key = Some(key);
            }
            "--no-toggle-key" => no_toggle_key = true,
            "--popup-key" => {
                let key = value()?;
                if key.trim().is_empty() {
                    return Err(format!("--popup-key cannot be empty\n{LAUNCH_USAGE}"));
                }
                popup_key = Some(key);
            }
            "--no-popup-key" => no_popup_key = true,
            "--term-key" => {
                let key = value()?;
                if key.trim().is_empty() {
                    return Err(format!("--term-key cannot be empty\n{LAUNCH_USAGE}"));
                }
                term_key = Some(key);
            }
            "--no-term-key" => no_term_key = true,
            "--status-key" => {
                let key = value()?;
                if key.trim().is_empty() {
                    return Err(format!("--status-key cannot be empty\n{LAUNCH_USAGE}"));
                }
                status_key = Some(key);
            }
            "--no-status-key" => no_status_key = true,
            "--session-name" => {
                let name = value()?;
                if name.trim().is_empty() {
                    return Err(format!("--session-name cannot be empty\n{LAUNCH_USAGE}"));
                }
                session_name = Some(name);
            }
            "--log-lines" => {
                log_lines = parse_positive_u16("--log-lines", &value()?, LAUNCH_USAGE)?;
            }
            "--tmux-status" => explicit_tmux_status = true,
            "--no-tmux-status" => no_tmux_status = true,
            "--memory" => enable_memory = true,
            "--no-memory" => disable_memory = true,
            "--vault" => {
                let dir = value()?;
                if dir.trim().is_empty() {
                    return Err(format!("--vault cannot be empty\n{LAUNCH_USAGE}"));
                }
                vault = Some(PathBuf::from(dir));
            }
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown launch option: {other}\n{LAUNCH_USAGE}"));
            }
            agent_name => {
                agent = Some(LaunchAgent::parse(agent_name).ok_or_else(|| {
                    format!(
                        "unknown agent: {agent_name} (expected claude, agy, antigravity, or opencode)\n{LAUNCH_USAGE}"
                    )
                })?);
                break;
            }
        }
    }

    if in_place && new_window {
        return Err(format!(
            "--in-place cannot be combined with --new-window\n{LAUNCH_USAGE}"
        ));
    }
    if toggle_key.is_some() && no_toggle_key {
        return Err(format!(
            "--toggle-key cannot be combined with --no-toggle-key\n{LAUNCH_USAGE}"
        ));
    }
    if popup_key.is_some() && no_popup_key {
        return Err(format!(
            "--popup-key cannot be combined with --no-popup-key\n{LAUNCH_USAGE}"
        ));
    }
    if term_key.is_some() && no_term_key {
        return Err(format!(
            "--term-key cannot be combined with --no-term-key\n{LAUNCH_USAGE}"
        ));
    }
    if status_key.is_some() && no_status_key {
        return Err(format!(
            "--status-key cannot be combined with --no-status-key\n{LAUNCH_USAGE}"
        ));
    }
    if explicit_tmux_status && no_tmux_status {
        return Err(format!(
            "--tmux-status cannot be combined with --no-tmux-status\n{LAUNCH_USAGE}"
        ));
    }
    if enable_memory && disable_memory {
        return Err(format!(
            "--memory cannot be combined with --no-memory\n{LAUNCH_USAGE}"
        ));
    }
    let tmux_status = !no_tmux_status;
    let memory = if enable_memory {
        Some(true)
    } else if disable_memory {
        Some(false)
    } else {
        None
    };

    let Some(agent) = agent else {
        return Err(format!(
            "missing agent to launch (expected claude, agy, antigravity, or opencode)\n{LAUNCH_USAGE}"
        ));
    };

    // Strip a single optional `--` separator right after `<agent>`, then forward everything verbatim.
    let mut agent_args: Vec<String> = Vec::new();
    if let Some(first) = args.next() {
        if first != "--" {
            agent_args.push(first);
        }
        agent_args.extend(args);
    }

    Ok(Command::Launch(LaunchOptions {
        agent,
        agent_args,
        current_dir,
        height,
        auto_resize,
        no_follow,
        boxes_only,
        in_place,
        new_window,
        toggle_key,
        no_toggle_key,
        popup_key,
        no_popup_key,
        term_key,
        no_term_key,
        status_key,
        no_status_key,
        session_name,
        log_lines,
        tmux_status,
        memory,
        vault,
        dry_run,
    }))
}

fn parse_mcp(args: impl Iterator<Item = String>, current_dir: PathBuf) -> Result<Command, String> {
    match parse_mcp_options(args, current_dir)? {
        Some(opts) => Ok(Command::Mcp(opts)),
        None => Ok(Command::McpHelp),
    }
}

fn parse_install_agents(raw: &str, usage: &str) -> Result<Vec<InstallAgent>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("all") {
            for agent in InstallAgent::ALL {
                if !out.contains(&agent) {
                    out.push(agent);
                }
            }
            continue;
        }
        let Some(agent) = InstallAgent::parse(trimmed) else {
            return Err(format!(
                "invalid --agent '{trimmed}': expected all, claude, agy, antigravity, or opencode\n{usage}"
            ));
        };
        if !out.contains(&agent) {
            out.push(agent);
        }
    }
    if out.is_empty() {
        return Err(format!("--agent cannot be empty\n{usage}"));
    }
    Ok(out)
}

fn parse_install(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(target) = args.next() else {
        return Err(format!(
            "missing install target (expected 'memory')\n{INSTALL_USAGE}"
        ));
    };
    match target.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::InstallHelp),
        "memory" => {}
        other => {
            return Err(format!(
                "unknown install target '{other}' (expected 'memory')\n{INSTALL_USAGE}"
            ));
        }
    }

    let mut agents: Vec<InstallAgent> = Vec::new();
    let mut vault_dir: Option<PathBuf> = None;
    let mut bin_path: Option<PathBuf> = None;
    let mut include_rules = true;
    let mut include_permissions = true;
    let mut include_hooks = true;
    let mut dry_run = false;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{INSTALL_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::InstallHelp),
            "--agent" => {
                for agent in parse_install_agents(&value()?, INSTALL_USAGE)? {
                    if !agents.contains(&agent) {
                        agents.push(agent);
                    }
                }
            }
            "--vault" => {
                let dir = value()?;
                if dir.trim().is_empty() {
                    return Err(format!("--vault cannot be empty\n{INSTALL_USAGE}"));
                }
                vault_dir = Some(PathBuf::from(dir));
            }
            "--bin" => {
                let path = value()?;
                if path.trim().is_empty() {
                    return Err(format!("--bin cannot be empty\n{INSTALL_USAGE}"));
                }
                bin_path = Some(PathBuf::from(path));
            }
            "--no-rules" => include_rules = false,
            "--no-permissions" => include_permissions = false,
            "--no-hooks" => include_hooks = false,
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown install option: {other}\n{INSTALL_USAGE}"));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{INSTALL_USAGE}"));
            }
        }
    }

    if agents.is_empty() {
        agents = InstallAgent::ALL.to_vec();
    }

    Ok(Command::InstallMemory(InstallMemoryCliOptions {
        agents,
        vault_dir,
        bin_path,
        include_rules,
        include_permissions,
        include_hooks,
        dry_run,
    }))
}

fn parse_uninstall(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(target) = args.next() else {
        return Err(format!(
            "missing uninstall target (expected 'memory')\n{UNINSTALL_USAGE}"
        ));
    };
    match target.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::UninstallHelp),
        "memory" => {}
        other => {
            return Err(format!(
                "unknown uninstall target '{other}' (expected 'memory')\n{UNINSTALL_USAGE}"
            ));
        }
    }

    let mut agents: Vec<InstallAgent> = Vec::new();
    let mut include_rules = true;
    let mut include_permissions = true;
    let mut include_hooks = true;
    let mut dry_run = false;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{UNINSTALL_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::UninstallHelp),
            "--agent" => {
                for agent in parse_install_agents(&value()?, UNINSTALL_USAGE)? {
                    if !agents.contains(&agent) {
                        agents.push(agent);
                    }
                }
            }
            "--no-rules" => include_rules = false,
            "--no-permissions" => include_permissions = false,
            "--no-hooks" => include_hooks = false,
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown uninstall option: {other}\n{UNINSTALL_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{UNINSTALL_USAGE}"));
            }
        }
    }

    if agents.is_empty() {
        agents = InstallAgent::ALL.to_vec();
    }

    Ok(Command::UninstallMemory(UninstallMemoryCliOptions {
        agents,
        include_rules,
        include_permissions,
        include_hooks,
        dry_run,
    }))
}

fn parse_mcp_options(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Option<McpOptions>, String> {
    let mut project_dir = current_dir;
    let mut project_explicit = false;
    let mut vault_dir: Option<PathBuf> = None;
    let mut require_env: Option<String> = None;
    let mut agent: Option<String> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MCP_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(None),
            "--project" => {
                let dir = value()?;
                if dir.trim().is_empty() {
                    return Err(format!("--project cannot be empty\n{MCP_USAGE}"));
                }
                project_dir = PathBuf::from(dir);
                project_explicit = true;
            }
            "--vault" => {
                let dir = value()?;
                if dir.trim().is_empty() {
                    return Err(format!("--vault cannot be empty\n{MCP_USAGE}"));
                }
                vault_dir = Some(PathBuf::from(dir));
            }
            "--require-env" => {
                let var = value()?;
                if var.trim().is_empty() {
                    return Err(format!("--require-env cannot be empty\n{MCP_USAGE}"));
                }
                require_env = Some(var);
            }
            "--agent" => {
                let name = value()?;
                if name.trim().is_empty() {
                    return Err(format!("--agent cannot be empty\n{MCP_USAGE}"));
                }
                agent = Some(name);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown mcp option: {other}\n{MCP_USAGE}"));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MCP_USAGE}"));
            }
        }
    }

    Ok(Some(McpOptions {
        project_dir,
        project_explicit,
        vault_dir,
        require_env,
        agent,
    }))
}

fn parse_memory(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let Some(subcmd) = args.next() else {
        return Err(format!("missing memory subcommand\n{MEMORY_USAGE}"));
    };
    match subcmd.as_str() {
        "-h" | "--help" | "help" => Ok(Command::MemoryHelp),
        "mcp" => match parse_mcp_options(args, current_dir)? {
            Some(opts) => Ok(Command::Memory(MemoryCommand::Mcp(opts))),
            None => Ok(Command::McpHelp),
        },
        "brief" => parse_memory_brief(args, current_dir),
        "search" => parse_memory_search(args, current_dir),
        "read" => parse_memory_read(args, current_dir),
        "write" => parse_memory_write(args, current_dir),
        "delete" => parse_memory_delete(args, current_dir),
        "list" => parse_memory_list(args, current_dir),
        "reindex" => parse_memory_reindex(args, current_dir),
        "path" => parse_memory_path(args, current_dir),
        "web" => parse_memory_web(args, current_dir),
        "handoff" => parse_memory_handoff(args, current_dir),
        "hook" => parse_memory_hook(args, current_dir),
        other => Err(format!(
            "unknown memory subcommand: {other}\n{MEMORY_USAGE}"
        )),
    }
}

fn parse_memory_hook(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let Some(subcmd) = args.next() else {
        return Err(format!(
            "missing hook subcommand (expected 'session-start', 'prompt', 'tool-use', or 'capture')\n{MEMORY_USAGE}"
        ));
    };
    if matches!(subcmd.as_str(), "-h" | "--help" | "help") {
        return Ok(Command::MemoryHelp);
    }

    let mut agent: Option<InstallAgent> = None;
    let mut vault_dir: Option<PathBuf> = None;
    let mut max_chars: Option<usize> = None;
    let mut event = "stop".to_owned();

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--agent" => {
                let raw = value()?;
                let Some(parsed) = InstallAgent::parse(&raw) else {
                    return Err(format!(
                        "invalid --agent '{raw}': expected claude, agy, antigravity, or opencode\n{MEMORY_USAGE}"
                    ));
                };
                agent = Some(parsed);
            }
            "--vault" => {
                let dir = value()?;
                if dir.trim().is_empty() {
                    return Err(format!("--vault cannot be empty\n{MEMORY_USAGE}"));
                }
                vault_dir = Some(PathBuf::from(dir));
            }
            "--max-chars" if matches!(subcmd.as_str(), "session-start" | "prompt") => {
                let raw = value()?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-chars '{raw}'\n{MEMORY_USAGE}"))?;
                max_chars = Some(parsed);
            }
            "--event" if subcmd == "capture" => {
                let raw = value()?;
                if raw.trim().is_empty() {
                    return Err(format!("--event cannot be empty\n{MEMORY_USAGE}"));
                }
                event = raw;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown hook option: {other}\n{MEMORY_USAGE}"));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    let agent = agent.unwrap_or(InstallAgent::Claude);
    match subcmd.as_str() {
        "session-start" => Ok(Command::Memory(MemoryCommand::Hook(
            HookCommand::SessionStart {
                agent,
                vault_dir,
                max_chars,
                fallback_cwd: current_dir,
            },
        ))),
        "prompt" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Prompt {
            agent,
            vault_dir,
            max_chars,
            fallback_cwd: current_dir,
        }))),
        "tool-use" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::ToolUse {
            agent,
            vault_dir,
            fallback_cwd: current_dir,
        }))),
        "capture" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Capture {
            agent,
            event,
            vault_dir,
            fallback_cwd: current_dir,
        }))),
        other => Err(format!(
            "unknown hook subcommand '{other}' (expected 'session-start', 'prompt', 'tool-use', or 'capture')\n{MEMORY_USAGE}"
        )),
    }
}

fn parse_non_empty_path(flag: &str, raw: String, usage: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err(format!("{flag} cannot be empty\n{usage}"));
    }
    Ok(PathBuf::from(raw))
}

fn parse_positive_usize(flag: &str, text: &str, usage: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid {flag}: {text} (expected positive integer)\n{usage}"))
}

fn parse_memory_brief(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut max_chars = DEFAULT_BRIEF_MAX_CHARS;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "--max-chars" => {
                max_chars = parse_positive_usize("--max-chars", &value()?, MEMORY_USAGE)?;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory brief option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    Ok(Command::Memory(MemoryCommand::Brief {
        project_dir,
        vault_dir,
        max_chars,
    }))
}

fn parse_memory_search(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = SearchScope::All;
    let mut limit = DEFAULT_MEMORY_SEARCH_LIMIT;
    let mut query_parts: Vec<String> = Vec::new();
    let mut literal_only = false;

    while let Some(token) = args.next() {
        if literal_only {
            query_parts.push(token);
            continue;
        }
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "--" => literal_only = true,
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "--scope" => {
                let raw = value()?;
                scope = SearchScope::parse(&raw).map_err(|e| format!("{e}\n{MEMORY_USAGE}"))?;
            }
            "--limit" => {
                limit = parse_positive_usize("--limit", &value()?, MEMORY_USAGE)?;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory search option: {other}\n{MEMORY_USAGE}"
                ));
            }
            word => query_parts.push(word.to_owned()),
        }
    }

    let query = query_parts.join(" ");
    if query.trim().is_empty() {
        return Err(format!("missing search query\n{MEMORY_USAGE}"));
    }

    Ok(Command::Memory(MemoryCommand::Search {
        project_dir,
        vault_dir,
        scope,
        limit,
        query,
    }))
}

fn parse_memory_read(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut page_ref: Option<String> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory read option: {other}\n{MEMORY_USAGE}"
                ));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(format!("page reference cannot be empty\n{MEMORY_USAGE}"));
                }
                if page_ref.is_some() {
                    return Err(format!("unexpected argument: {positional}\n{MEMORY_USAGE}"));
                }
                page_ref = Some(positional.to_owned());
            }
        }
    }

    let Some(page_ref) = page_ref else {
        return Err(format!("missing page reference\n{MEMORY_USAGE}"));
    };

    Ok(Command::Memory(MemoryCommand::Read {
        project_dir,
        vault_dir,
        page_ref,
    }))
}

fn parse_memory_write(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = Scope::Project;
    let mut kind: Option<Kind> = None;
    let mut slug: Option<String> = None;
    let mut title: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut body: Option<String> = None;
    let mut body_stdin = false;
    let mut tags: Vec<String> = Vec::new();
    let mut links: Vec<String> = Vec::new();
    let mut expires_at: Option<String> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "--scope" => {
                let raw = value()?;
                scope = Scope::parse(&raw).map_err(|e| format!("{e}\n{MEMORY_USAGE}"))?;
            }
            "--kind" => {
                let raw = value()?;
                kind = Some(Kind::parse(&raw).map_err(|e| format!("{e}\n{MEMORY_USAGE}"))?);
            }
            "--slug" => {
                let raw = value()?;
                if raw.trim().is_empty() {
                    return Err(format!("--slug cannot be empty\n{MEMORY_USAGE}"));
                }
                slug = Some(raw);
            }
            "--title" => {
                let raw = value()?;
                if raw.trim().is_empty() {
                    return Err(format!("--title cannot be empty\n{MEMORY_USAGE}"));
                }
                title = Some(raw);
            }
            "--summary" => {
                let raw = value()?;
                if raw.trim().is_empty() {
                    return Err(format!("--summary cannot be empty\n{MEMORY_USAGE}"));
                }
                summary = Some(raw);
            }
            "--body" => {
                body = Some(value()?);
            }
            "--body-stdin" => body_stdin = true,
            "--tag" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    tags.push(raw);
                }
            }
            "--link" => {
                let raw = value()?;
                if !raw.trim().is_empty() {
                    links.push(raw);
                }
            }
            "--expires-at" => {
                let raw = value()?;
                if raw.trim().is_empty() {
                    return Err(format!("--expires-at cannot be empty\n{MEMORY_USAGE}"));
                }
                expires_at = Some(raw);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory write option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    if body.is_some() && body_stdin {
        return Err(format!(
            "--body cannot be combined with --body-stdin\n{MEMORY_USAGE}"
        ));
    }
    let Some(kind) = kind else {
        return Err(format!("missing required option --kind\n{MEMORY_USAGE}"));
    };
    let Some(slug) = slug else {
        return Err(format!("missing required option --slug\n{MEMORY_USAGE}"));
    };
    let Some(title) = title else {
        return Err(format!("missing required option --title\n{MEMORY_USAGE}"));
    };
    let Some(summary) = summary else {
        return Err(format!("missing required option --summary\n{MEMORY_USAGE}"));
    };

    Ok(Command::Memory(MemoryCommand::Write {
        project_dir,
        vault_dir,
        scope,
        kind,
        slug,
        title,
        summary,
        body,
        body_stdin,
        tags,
        links,
        expires_at,
    }))
}

fn parse_memory_delete(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut page_ref: Option<String> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory delete option: {other}\n{MEMORY_USAGE}"
                ));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(format!("page reference cannot be empty\n{MEMORY_USAGE}"));
                }
                if page_ref.is_some() {
                    return Err(format!("unexpected argument: {positional}\n{MEMORY_USAGE}"));
                }
                page_ref = Some(positional.to_owned());
            }
        }
    }

    let Some(page_ref) = page_ref else {
        return Err(format!("missing page reference\n{MEMORY_USAGE}"));
    };

    Ok(Command::Memory(MemoryCommand::Delete {
        project_dir,
        vault_dir,
        page_ref,
    }))
}

fn parse_memory_list(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = SearchScope::All;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "--scope" => {
                let raw = value()?;
                scope = SearchScope::parse(&raw).map_err(|e| format!("{e}\n{MEMORY_USAGE}"))?;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory list option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    Ok(Command::Memory(MemoryCommand::List {
        project_dir,
        vault_dir,
        scope,
    }))
}

fn parse_memory_reindex(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut all = false;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "--all" => all = true,
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory reindex option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    Ok(Command::Memory(MemoryCommand::Reindex {
        project_dir,
        vault_dir,
        all,
    }))
}

fn parse_memory_path(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory path option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    Ok(Command::Memory(MemoryCommand::Path {
        project_dir,
        vault_dir,
    }))
}

fn parse_memory_web(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut port = DEFAULT_WEB_PORT;
    let mut open = false;
    let mut days = DEFAULT_ANALYTICS_DAYS;

    while let Some(token) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
        };
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?,
            "--vault" => {
                vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
            }
            "-p" | "--port" => {
                let raw = value()?;
                port = raw.parse::<u16>().map_err(|_| {
                    format!("invalid --port: {raw} (expected 0..=65535)\n{MEMORY_USAGE}")
                })?;
            }
            "--open" => open = true,
            "--days" => {
                days = parse_positive_usize("--days", &value()?, MEMORY_USAGE)?.clamp(1, 365);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown memory web option: {other}\n{MEMORY_USAGE}"
                ));
            }
            other => {
                return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
            }
        }
    }

    Ok(Command::Memory(MemoryCommand::Web {
        project_dir,
        vault_dir,
        port,
        open,
        days,
    }))
}

fn parse_memory_handoff(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let Some(action) = args.next() else {
        return Err(format!(
            "missing handoff action (expected create, accept, cancel, or list)\n{MEMORY_USAGE}"
        ));
    };
    match action.as_str() {
        "-h" | "--help" | "help" => Ok(Command::MemoryHelp),
        "create" => {
            let mut project_dir = current_dir;
            let mut vault_dir: Option<PathBuf> = None;
            let mut title: Option<String> = None;
            let mut summary: Option<String> = None;
            let mut next_steps: Vec<String> = Vec::new();
            let mut files: Vec<String> = Vec::new();
            let mut from_agent: Option<String> = None;

            while let Some(token) = args.next() {
                let mut value = || {
                    args.next()
                        .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
                };
                match token.as_str() {
                    "-h" | "--help" => return Ok(Command::MemoryHelp),
                    "--project" => {
                        project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?;
                    }
                    "--vault" => {
                        vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
                    }
                    "--title" => {
                        let raw = value()?;
                        if raw.trim().is_empty() {
                            return Err(format!("--title cannot be empty\n{MEMORY_USAGE}"));
                        }
                        title = Some(raw);
                    }
                    "--summary" => {
                        let raw = value()?;
                        if raw.trim().is_empty() {
                            return Err(format!("--summary cannot be empty\n{MEMORY_USAGE}"));
                        }
                        summary = Some(raw);
                    }
                    "--next" => {
                        let raw = value()?;
                        if !raw.trim().is_empty() {
                            next_steps.push(raw);
                        }
                    }
                    "--file" => {
                        let raw = value()?;
                        if !raw.trim().is_empty() {
                            files.push(raw);
                        }
                    }
                    "--from-agent" => {
                        let raw = value()?;
                        if raw.trim().is_empty() {
                            return Err(format!("--from-agent cannot be empty\n{MEMORY_USAGE}"));
                        }
                        from_agent = Some(raw);
                    }
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "unknown memory handoff create option: {other}\n{MEMORY_USAGE}"
                        ));
                    }
                    other => {
                        return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
                    }
                }
            }

            let Some(title) = title else {
                return Err(format!("missing required option --title\n{MEMORY_USAGE}"));
            };
            let Some(summary) = summary else {
                return Err(format!("missing required option --summary\n{MEMORY_USAGE}"));
            };

            Ok(Command::Memory(MemoryCommand::Handoff(
                HandoffCommand::Create {
                    project_dir,
                    vault_dir,
                    title,
                    summary,
                    next_steps,
                    files,
                    from_agent,
                },
            )))
        }
        "accept" | "cancel" => {
            let is_accept = action == "accept";
            let mut project_dir = current_dir;
            let mut vault_dir: Option<PathBuf> = None;
            let mut id: Option<String> = None;

            while let Some(token) = args.next() {
                let mut value = || {
                    args.next()
                        .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
                };
                match token.as_str() {
                    "-h" | "--help" => return Ok(Command::MemoryHelp),
                    "--project" => {
                        project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?;
                    }
                    "--vault" => {
                        vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
                    }
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "unknown memory handoff {action} option: {other}\n{MEMORY_USAGE}"
                        ));
                    }
                    positional => {
                        if positional.trim().is_empty() {
                            return Err(format!("handoff ID cannot be empty\n{MEMORY_USAGE}"));
                        }
                        if id.is_some() {
                            return Err(format!(
                                "unexpected argument: {positional}\n{MEMORY_USAGE}"
                            ));
                        }
                        id = Some(positional.to_owned());
                    }
                }
            }

            let cmd = if is_accept {
                HandoffCommand::Accept {
                    project_dir,
                    vault_dir,
                    id,
                }
            } else {
                HandoffCommand::Cancel {
                    project_dir,
                    vault_dir,
                    id,
                }
            };
            Ok(Command::Memory(MemoryCommand::Handoff(cmd)))
        }
        "list" => {
            let mut project_dir = current_dir;
            let mut vault_dir: Option<PathBuf> = None;
            let mut all = false;

            while let Some(token) = args.next() {
                let mut value = || {
                    args.next()
                        .ok_or_else(|| format!("{token} requires a value\n{MEMORY_USAGE}"))
                };
                match token.as_str() {
                    "-h" | "--help" => return Ok(Command::MemoryHelp),
                    "--project" => {
                        project_dir = parse_non_empty_path("--project", value()?, MEMORY_USAGE)?;
                    }
                    "--vault" => {
                        vault_dir = Some(parse_non_empty_path("--vault", value()?, MEMORY_USAGE)?);
                    }
                    "--all" => all = true,
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "unknown memory handoff list option: {other}\n{MEMORY_USAGE}"
                        ));
                    }
                    other => {
                        return Err(format!("unexpected argument: {other}\n{MEMORY_USAGE}"));
                    }
                }
            }

            Ok(Command::Memory(MemoryCommand::Handoff(
                HandoffCommand::List {
                    project_dir,
                    vault_dir,
                    all,
                },
            )))
        }
        other => Err(format!(
            "unknown memory handoff action: {other} (expected create, accept, cancel, or list)\n{MEMORY_USAGE}"
        )),
    }
}

fn parse_positive_u16(flag: &str, text: &str, usage: &str) -> Result<u16, String> {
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
        other => Err(format!(
            "invalid source: {other} (expected auto, claude, antigravity, or opencode)\n{USAGE}"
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        parse(
            args.iter().map(|a| (*a).to_owned()),
            PathBuf::from("/does/not/exist"),
        )
    }

    #[test]
    fn no_arguments_opens_the_panel() {
        let Ok(Command::Panel(_, opts)) = parse_args(&[]) else {
            panic!("expected panel");
        };
        assert!(!opts.stats);
        assert!(!opts.logs);

        let Ok(Command::Panel(_, opts)) = parse_args(&["--stats"]) else {
            panic!("expected panel");
        };
        assert!(opts.stats);
    }

    #[test]
    fn help_and_version() {
        assert!(matches!(parse_args(&["--help"]), Ok(Command::Help)));
        assert!(matches!(parse_args(&["-h"]), Ok(Command::Help)));
        assert!(matches!(parse_args(&["--version"]), Ok(Command::Version)));
        assert!(matches!(
            parse_args(&["launch", "--help"]),
            Ok(Command::LaunchHelp)
        ));
        assert!(matches!(
            parse_args(&["launch", "-h"]),
            Ok(Command::LaunchHelp)
        ));
    }

    #[test]
    fn headless_with_options() {
        let Ok(Command::Headless(_, c)) = parse_args(&[
            "--headless",
            "--duration",
            "0.5",
            "--interval",
            "100",
            "--quiet",
        ]) else {
            panic!("expected headless");
        };
        assert_eq!(c.duration, Duration::from_millis(500));
        assert_eq!(c.interval, Duration::from_millis(100));
        assert!(!c.per_round);
    }

    #[test]
    fn headless_option_without_headless_is_a_usage_error() {
        let e = parse_args(&["--duration", "1"]).unwrap_err();
        assert!(e.contains("--duration only applies with --headless"), "{e}");
    }

    #[test]
    fn unknown_and_missing_value_bring_the_usage() {
        let e = parse_args(&["--xpto"]).unwrap_err();
        assert!(e.contains("unknown argument: --xpto") && e.contains("usage:"));
        let e = parse_args(&["--root"]).unwrap_err();
        assert!(e.contains("--root requires a value"));
    }

    #[test]
    fn the_help_documents_the_real_options_and_the_configuration() {
        let help = help_text();
        for expected in [
            "launch <agent>",
            "tmux-toggle [PANE_ID]",
            "--auto",
            "--logs",
            "--wait",
            "--wait-new",
            "--follow",
            "--after",
            "--exclude-session",
            "--tmux-auto-resize",
            "--tmux-pane",
            "--tmux-agent-pane",
            "--log-lines",
            "--watch-pid",
            "--headless",
            "--duration",
            "--interval",
            "--no-recompute",
            "--quiet",
            "--stats",
            "--source",
            "--file",
            "--session",
            "--project",
            "--root",
            "--version",
            "frame_rate",
            "default 4",
            "config.toml",
            "XDG_CONFIG_HOME",
            "theme",
            "themes",
            "gemini_pro",
            "gemini_flash",
        ] {
            assert!(help.contains(expected), "missing {expected:?}");
        }
        let lhelp = launch_help_text();
        for expected in [
            "claude",
            "agy, antigravity",
            "opencode",
            "--height",
            "--no-auto-resize",
            "--no-follow",
            "--boxes-only",
            "--new-window",
            "--in-place",
            "--toggle-key",
            "--no-toggle-key",
            "--session-name",
            "--log-lines",
            "--tmux-status",
            "--dry-run",
        ] {
            assert!(lhelp.contains(expected), "launch help missing {expected:?}");
        }
    }

    #[test]
    fn source_flag_parses_known_values_and_rejects_unknown() {
        let Ok(Command::Panel(t, _)) = parse_args(&[]) else {
            panic!("expected panel");
        };
        assert_eq!(t.source, SourceChoice::Auto);
        assert!(!t.auto);
        let Ok(Command::Panel(t, _)) = parse_args(&["--source", "claude"]) else {
            panic!("expected panel");
        };
        assert_eq!(t.source, SourceChoice::Claude);
        let Ok(Command::Panel(t, _)) = parse_args(&["--source", "antigravity"]) else {
            panic!("expected panel");
        };
        assert_eq!(t.source, SourceChoice::Antigravity);
        let Ok(Command::Panel(t, _)) = parse_args(&["--source", "opencode"]) else {
            panic!("expected panel");
        };
        assert_eq!(t.source, SourceChoice::OpenCode);
        let err = parse_args(&["--source", "other"]).unwrap_err();
        assert!(err.contains("invalid source: other"), "{err}");
    }

    #[test]
    fn auto_flag_alone_opens_panel_with_auto_enabled() {
        let Ok(Command::Panel(t, opts)) = parse_args(&["--auto"]) else {
            panic!("expected panel");
        };
        assert!(t.auto);
        assert!(!opts.stats);
        assert_eq!(t.source, SourceChoice::Auto);
        assert_eq!(t.request.current_dir, PathBuf::from("/does/not/exist"));
        assert!(t.request.file.is_none());
        assert!(t.request.session.is_none());
        assert!(t.request.project.is_none());
        assert!(t.root.is_none());
    }

    #[test]
    fn auto_flag_combines_with_source_project_root_stats_and_headless() {
        let Ok(Command::Panel(t, opts)) = parse_args(&[
            "--auto",
            "--source",
            "claude",
            "--project",
            "/tmp/my-repo",
            "--root",
            "/tmp/root",
            "--stats",
        ]) else {
            panic!("expected panel");
        };
        assert!(t.auto);
        assert!(opts.stats);
        assert_eq!(t.source, SourceChoice::Claude);
        assert_eq!(t.request.project, Some(PathBuf::from("/tmp/my-repo")));
        assert_eq!(t.root, Some(PathBuf::from("/tmp/root")));

        let Ok(Command::Headless(t, cfg)) = parse_args(&[
            "--auto",
            "--source",
            "antigravity",
            "--project",
            "/tmp/my-repo",
            "--root",
            "/tmp/root",
            "--headless",
            "--duration",
            "1.5",
            "--interval",
            "250",
            "--no-recompute",
            "--quiet",
        ]) else {
            panic!("expected headless");
        };
        assert!(t.auto);
        assert_eq!(t.source, SourceChoice::Antigravity);
        assert_eq!(t.request.project, Some(PathBuf::from("/tmp/my-repo")));
        assert_eq!(t.root, Some(PathBuf::from("/tmp/root")));
        assert_eq!(cfg.duration, Duration::from_millis(1500));
        assert_eq!(cfg.interval, Duration::from_millis(250));
        assert!(!cfg.recalculate);
        assert!(!cfg.per_round);
    }

    #[test]
    fn auto_flag_rejects_explicit_targets() {
        for (args, expected_fragment) in [
            (&["--auto", "--file", "/tmp/a.jsonl"][..], "--file"),
            (&["--file", "/tmp/a.jsonl", "--auto"][..], "--file"),
            (&["--auto", "--session", "abc-123"][..], "--session"),
            (&["--session", "abc-123", "--auto"][..], "--session"),
            (&["--auto", "abc-123"][..], "positional TARGET"),
            (&["abc-123", "--auto"][..], "positional TARGET"),
        ] {
            let err = parse_args(args).unwrap_err();
            assert!(
                err.contains("--auto cannot be combined with")
                    && err.contains(expected_fragment)
                    && err.contains("usage: agent-manager"),
                "args={args:?} err={err}"
            );
        }
    }

    #[test]
    fn panel_waiting_and_tmux_flags_parse() {
        let Ok(Command::Panel(t, opts)) = parse_args(&[
            "--source",
            "antigravity",
            "--project",
            "/tmp/p",
            "--logs",
            "--wait-new",
            "--after",
            "1700000000000",
            "--exclude-session",
            "s1",
            "--exclude-session",
            "s2",
            "--tmux-auto-resize",
            "--tmux-pane",
            "%42",
            "--tmux-agent-pane",
            "%41",
            "--log-lines",
            "6",
            "--watch-pid",
            "12345",
        ]) else {
            panic!("expected panel");
        };
        assert_eq!(t.source, SourceChoice::Antigravity);
        assert_eq!(t.request.project, Some(PathBuf::from("/tmp/p")));
        assert!(opts.logs);
        assert!(opts.wait_new);
        assert_eq!(opts.after_ms, Some(1_700_000_000_000));
        assert_eq!(opts.exclude_sessions, vec!["s1", "s2"]);
        assert!(opts.tmux_auto_resize);
        assert_eq!(opts.tmux_pane.as_deref(), Some("%42"));
        assert_eq!(opts.tmux_agent_pane.as_deref(), Some("%41"));
        assert_eq!(opts.log_lines, Some(6));
        assert_eq!(opts.watch_pid, Some(12345));
    }

    #[test]
    fn wait_new_rejects_explicit_targets_and_headless_rejects_panel_flags() {
        let err = parse_args(&["--wait-new", "--session", "abc"]).unwrap_err();
        assert!(
            err.contains("--wait-new cannot be combined with --session"),
            "{err}"
        );

        let err = parse_args(&["--headless", "--logs"]).unwrap_err();
        assert!(err.contains("--logs only applies to the panel"), "{err}");

        let err = parse_args(&["--headless", "--tmux-auto-resize"]).unwrap_err();
        assert!(
            err.contains("--tmux-auto-resize only applies to the panel"),
            "{err}"
        );

        let err = parse_args(&["--headless", "--tmux-agent-pane", "%1"]).unwrap_err();
        assert!(
            err.contains("--tmux-agent-pane only applies to the panel"),
            "{err}"
        );

        let err = parse_args(&["--tmux-agent-pane", ""]).unwrap_err();
        assert!(err.contains("--tmux-agent-pane cannot be empty"), "{err}");
    }

    #[test]
    fn launch_parses_all_agents_options_and_forwards_args() {
        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.agent, LaunchAgent::Claude);
        assert!(o.agent_args.is_empty());
        assert_eq!(o.height, None);
        assert!(o.auto_resize);
        assert!(!o.no_follow);
        assert!(!o.boxes_only);
        assert!(!o.in_place);
        assert!(!o.new_window);
        assert_eq!(o.toggle_key, None);
        assert!(!o.no_toggle_key);
        assert_eq!(o.popup_key, None);
        assert!(!o.no_popup_key);
        assert_eq!(o.status_key, None);
        assert!(!o.no_status_key);
        assert_eq!(o.log_lines, DEFAULT_LAUNCH_LOG_LINES);
        assert!(o.tmux_status);
        assert!(!o.dry_run);

        let Ok(Command::Launch(o)) = parse_args(&[
            "launch",
            "-H",
            "12",
            "--boxes-only",
            "--here",
            "--session-name",
            "dev",
            "--log-lines",
            "4",
            "--tmux-status",
            "--dry-run",
            "agy",
            "--",
            "--model",
            "gemini-4-neon-high",
            "--help",
        ]) else {
            panic!("expected launch");
        };
        assert_eq!(o.agent, LaunchAgent::Antigravity);
        assert_eq!(o.height, Some(12));
        assert!(!o.auto_resize);
        assert!(o.boxes_only);
        assert!(o.in_place);
        assert_eq!(o.session_name.as_deref(), Some("dev"));
        assert_eq!(o.log_lines, 4);
        assert!(o.tmux_status);
        assert!(o.dry_run);
        assert_eq!(
            o.agent_args,
            vec!["--model", "gemini-4-neon-high", "--help"]
        );

        // Forwarding without `--` stops parsing at `<agent>` and passes everything verbatim.
        let Ok(Command::Launch(o)) = parse_args(&[
            "launch",
            "--no-auto-resize",
            "opencode",
            "--session",
            "ses_123",
            "--height",
            "99",
        ]) else {
            panic!("expected launch");
        };
        assert_eq!(o.agent, LaunchAgent::OpenCode);
        assert!(!o.auto_resize);
        assert_eq!(o.height, None);
        assert_eq!(o.agent_args, vec!["--session", "ses_123", "--height", "99"]);

        // `antigravity` alias maps to Antigravity (`agy`).
        let Ok(Command::Launch(o)) = parse_args(&["launch", "antigravity"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.agent, LaunchAgent::Antigravity);
        assert_eq!(o.agent.binary_name(), "agy");

        // `--no-tmux-status` disables status bar; after `<agent>` is forwarded verbatim.
        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-tmux-status", "claude"]) else {
            panic!("expected launch");
        };
        assert!(!o.tmux_status);
        assert!(o.agent_args.is_empty());

        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--no-tmux-status"]) else {
            panic!("expected launch");
        };
        assert!(o.tmux_status);
        assert_eq!(o.agent_args, vec!["--no-tmux-status"]);

        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--tmux-status"]) else {
            panic!("expected launch");
        };
        assert!(o.tmux_status);
        assert_eq!(o.agent_args, vec!["--tmux-status"]);

        // `--no-follow` before `<agent>` sets `no_follow = true`; after `<agent>` is forwarded.
        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-follow", "claude"]) else {
            panic!("expected launch");
        };
        assert!(o.no_follow);
        assert!(o.agent_args.is_empty());

        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--no-follow"]) else {
            panic!("expected launch");
        };
        assert!(!o.no_follow);
        assert_eq!(o.agent_args, vec!["--no-follow"]);

        // `-w` / `--new-window`, `--toggle-key`, and `--no-toggle-key` before vs after `<agent>`.
        let Ok(Command::Launch(o)) =
            parse_args(&["launch", "-w", "--toggle-key", "M-m", "claude", "-w"])
        else {
            panic!("expected launch");
        };
        assert!(o.new_window);
        assert!(!o.in_place);
        assert_eq!(o.toggle_key.as_deref(), Some("M-m"));
        assert!(!o.no_toggle_key);
        assert_eq!(o.agent_args, vec!["-w"]);

        let Ok(Command::Launch(o)) =
            parse_args(&["launch", "--new-window", "--no-toggle-key", "opencode"])
        else {
            panic!("expected launch");
        };
        assert!(o.new_window);
        assert!(o.no_toggle_key);
        assert_eq!(o.toggle_key, None);
    }

    #[test]
    fn launch_validates_missing_or_unknown_agent_and_options() {
        let err = parse_args(&["launch"]).unwrap_err();
        assert!(err.contains("missing agent"), "{err}");

        let err = parse_args(&["launch", "--boxes-only"]).unwrap_err();
        assert!(err.contains("missing agent"), "{err}");

        let err = parse_args(&["launch", "codex"]).unwrap_err();
        assert!(err.contains("unknown agent: codex"), "{err}");

        let err = parse_args(&["launch", "--bogus", "claude"]).unwrap_err();
        assert!(err.contains("unknown launch option: --bogus"), "{err}");

        let err = parse_args(&["launch", "--height", "0", "claude"]).unwrap_err();
        assert!(err.contains("invalid --height"), "{err}");

        let err = parse_args(&["launch", "--in-place", "--new-window", "claude"]).unwrap_err();
        assert!(
            err.contains("--in-place cannot be combined with --new-window"),
            "{err}"
        );

        let err = parse_args(&["launch", "--here", "-w", "claude"]).unwrap_err();
        assert!(
            err.contains("--in-place cannot be combined with --new-window"),
            "{err}"
        );

        let err =
            parse_args(&["launch", "--toggle-key", "a", "--no-toggle-key", "claude"]).unwrap_err();
        assert!(
            err.contains("--toggle-key cannot be combined with --no-toggle-key"),
            "{err}"
        );

        let err = parse_args(&["launch", "--toggle-key", "  ", "claude"]).unwrap_err();
        assert!(err.contains("--toggle-key cannot be empty"), "{err}");
    }

    #[test]
    fn tmux_toggle_subcommand_parses_optional_pane_id_and_validates() {
        assert!(matches!(
            parse_args(&["tmux-toggle"]),
            Ok(Command::TmuxToggle(None))
        ));
        let Ok(Command::TmuxToggle(pane)) = parse_args(&["tmux-toggle", "%42"]) else {
            panic!("expected tmux-toggle");
        };
        assert_eq!(pane.as_deref(), Some("%42"));

        assert!(matches!(
            parse_args(&["tmux-toggle", "--help"]),
            Ok(Command::Help)
        ));

        let err = parse_args(&["tmux-toggle", "--bogus"]).unwrap_err();
        assert!(err.contains("unknown tmux-toggle option"), "{err}");

        let err = parse_args(&["tmux-toggle", ""]).unwrap_err();
        assert!(err.contains("pane ID cannot be empty"), "{err}");

        let err = parse_args(&["tmux-toggle", "%1", "%2"]).unwrap_err();
        assert!(err.contains("unexpected argument: %2"), "{err}");
    }

    #[test]
    fn launch_popup_key_flags_parse_and_validate() {
        let Ok(Command::Launch(o)) = parse_args(&["launch", "--popup-key", "p", "claude"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.popup_key.as_deref(), Some("p"));
        assert!(!o.no_popup_key);

        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-popup-key", "agy"]) else {
            panic!("expected launch");
        };
        assert!(o.no_popup_key);
        assert_eq!(o.popup_key, None);

        let err =
            parse_args(&["launch", "--popup-key", "A", "--no-popup-key", "claude"]).unwrap_err();
        assert!(
            err.contains("--popup-key cannot be combined with --no-popup-key"),
            "{err}"
        );

        let err = parse_args(&["launch", "--popup-key", "  ", "claude"]).unwrap_err();
        assert!(err.contains("--popup-key cannot be empty"), "{err}");

        // `--status-key`, `--no-status-key`, and `--tmux-status` / `--no-tmux-status` conflict.
        let Ok(Command::Launch(o)) = parse_args(&["launch", "--status-key", "S", "claude"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.status_key.as_deref(), Some("S"));
        assert!(!o.no_status_key);

        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-status-key", "agy"]) else {
            panic!("expected launch");
        };
        assert!(o.no_status_key);
        assert_eq!(o.status_key, None);

        let err =
            parse_args(&["launch", "--status-key", "b", "--no-status-key", "claude"]).unwrap_err();
        assert!(
            err.contains("--status-key cannot be combined with --no-status-key"),
            "{err}"
        );

        let err = parse_args(&["launch", "--status-key", "  ", "claude"]).unwrap_err();
        assert!(err.contains("--status-key cannot be empty"), "{err}");

        // `--term-key` and `--no-term-key`.
        let Ok(Command::Launch(o)) = parse_args(&["launch", "--term-key", "T", "claude"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.term_key.as_deref(), Some("T"));
        assert!(!o.no_term_key);

        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-term-key", "agy"]) else {
            panic!("expected launch");
        };
        assert!(o.no_term_key);
        assert_eq!(o.term_key, None);

        let err =
            parse_args(&["launch", "--term-key", "t", "--no-term-key", "claude"]).unwrap_err();
        assert!(
            err.contains("--term-key cannot be combined with --no-term-key"),
            "{err}"
        );

        let err = parse_args(&["launch", "--term-key", "  ", "claude"]).unwrap_err();
        assert!(err.contains("--term-key cannot be empty"), "{err}");

        let err =
            parse_args(&["launch", "--tmux-status", "--no-tmux-status", "claude"]).unwrap_err();
        assert!(
            err.contains("--tmux-status cannot be combined with --no-tmux-status"),
            "{err}"
        );
    }

    #[test]
    fn tmux_popup_subcommand_parses_options_and_validates() {
        let Ok(Command::TmuxPopup(o)) = parse_args(&["tmux-popup"]) else {
            panic!("expected tmux-popup");
        };
        assert_eq!(o.pane_id, None);
        assert_eq!(o.client, None);
        assert_eq!(o.width, DEFAULT_POPUP_WIDTH);
        assert_eq!(o.height, DEFAULT_POPUP_HEIGHT);

        let Ok(Command::TmuxPopup(o)) = parse_args(&[
            "tmux-popup",
            "-W",
            "80%",
            "-H",
            "18",
            "-c",
            "/dev/ttys003",
            "%12",
        ]) else {
            panic!("expected tmux-popup");
        };
        assert_eq!(o.width, "80%");
        assert_eq!(o.height, "18");
        assert_eq!(o.client.as_deref(), Some("/dev/ttys003"));
        assert_eq!(o.pane_id.as_deref(), Some("%12"));

        assert!(matches!(
            parse_args(&["tmux-popup", "--help"]),
            Ok(Command::TmuxPopupHelp)
        ));

        let err = parse_args(&["tmux-popup", "--width", "0%"]).unwrap_err();
        assert!(err.contains("invalid --width"), "{err}");

        let err = parse_args(&["tmux-popup", "--height", "120%"]).unwrap_err();
        assert!(err.contains("invalid --height"), "{err}");

        let err = parse_args(&["tmux-popup", "%1", "%2"]).unwrap_err();
        assert!(err.contains("unexpected argument: %2"), "{err}");
    }

    #[test]
    fn tmux_status_subcommand_parses_options_and_validates() {
        let Ok(Command::TmuxStatus(o)) = parse_args(&["tmux-status"]) else {
            panic!("expected tmux-status");
        };
        assert_eq!(o.pane_id, None);
        assert_eq!(o.project, None);
        assert_eq!(o.source, SourceChoice::Auto);
        assert_eq!(o.vault, None);
        assert_eq!(o.color, StatusColorMode::State);
        assert_eq!(o.max_dots, DEFAULT_STATUS_MAX_DOTS);
        assert!(o.show_session);
        assert!(o.show_memory);

        let Ok(Command::TmuxStatus(o)) = parse_args(&[
            "tmux-status",
            "--pane",
            "%7",
            "--project",
            "/tmp/repo",
            "--source",
            "agy",
            "--vault",
            "/tmp/vault",
            "--color",
            "model",
            "--max-dots",
            "6",
            "--no-session",
            "--no-memory",
        ]) else {
            panic!("expected tmux-status");
        };
        assert_eq!(o.pane_id.as_deref(), Some("%7"));
        assert_eq!(o.project, Some(PathBuf::from("/tmp/repo")));
        assert_eq!(o.source, SourceChoice::Antigravity);
        assert_eq!(o.vault, Some(PathBuf::from("/tmp/vault")));
        assert_eq!(o.color, StatusColorMode::Model);
        assert_eq!(o.max_dots, 6);
        assert!(!o.show_session);
        assert!(!o.show_memory);

        assert!(matches!(
            parse_args(&["tmux-status", "-h"]),
            Ok(Command::TmuxStatusHelp)
        ));

        let err = parse_args(&["tmux-status", "--color", "rainbow"]).unwrap_err();
        assert!(err.contains("invalid --color"), "{err}");

        let err = parse_args(&["tmux-status", "--max-dots", "0"]).unwrap_err();
        assert!(err.contains("invalid --max-dots"), "{err}");

        let err = parse_args(&["tmux-status", "--bogus"]).unwrap_err();
        assert!(err.contains("unknown tmux-status option"), "{err}");
    }

    #[test]
    fn positional_target_still_works_for_non_launch_first_arg() {
        let Ok(Command::Panel(t, _)) = parse_args(&["ses_abc123"]) else {
            panic!("expected panel");
        };
        assert_eq!(t.request.session.as_deref(), Some("ses_abc123"));
    }

    #[test]
    fn panel_boxes_only_parses_and_rejects_logs_conflict() {
        let Ok(Command::Panel(_, opts)) = parse_args(&["--boxes-only"]) else {
            panic!("expected panel");
        };
        assert!(opts.boxes_only);
        assert!(!opts.logs);

        let err = parse_args(&["--logs", "--boxes-only"]).unwrap_err();
        assert!(
            err.contains("--logs cannot be combined with --boxes-only"),
            "{err}"
        );

        let err = parse_args(&["--headless", "--boxes-only"]).unwrap_err();
        assert!(
            err.contains("--boxes-only only applies to the panel"),
            "{err}"
        );
    }

    #[test]
    fn panel_follow_parses_and_rejects_headless() {
        let Ok(Command::Panel(_, opts)) = parse_args(&[]) else {
            panic!("expected panel");
        };
        assert!(!opts.follow);

        let Ok(Command::Panel(t, opts)) = parse_args(&[
            "--source",
            "claude",
            "--project",
            "/tmp/proj",
            "--session",
            "11111111-2222-4333-8444-555555555555",
            "--wait",
            "--follow",
        ]) else {
            panic!("expected panel");
        };
        assert!(opts.follow);
        assert!(opts.wait);
        assert_eq!(t.source, SourceChoice::Claude);
        assert_eq!(
            t.request.session.as_deref(),
            Some("11111111-2222-4333-8444-555555555555")
        );

        let Ok(Command::Panel(t, opts)) = parse_args(&["--auto", "--follow"]) else {
            panic!("expected panel");
        };
        assert!(t.auto);
        assert!(opts.follow);

        let err = parse_args(&["--headless", "--follow"]).unwrap_err();
        assert!(err.contains("--follow only applies to the panel"), "{err}");
    }

    #[test]
    fn launch_memory_and_vault_flags_parse_and_validate() {
        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.memory, None);
        assert_eq!(o.vault, None);

        let Ok(Command::Launch(o)) =
            parse_args(&["launch", "--memory", "--vault", "/tmp/my-vault", "claude"])
        else {
            panic!("expected launch");
        };
        assert_eq!(o.memory, Some(true));
        assert_eq!(o.vault, Some(PathBuf::from("/tmp/my-vault")));

        let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-memory", "agy"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.memory, Some(false));
        assert_eq!(o.vault, None);

        // Flags after `<agent>` are forwarded verbatim, not parsed by launch.
        let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--memory"]) else {
            panic!("expected launch");
        };
        assert_eq!(o.memory, None);
        assert_eq!(o.agent_args, vec!["--memory"]);

        let err = parse_args(&["launch", "--memory", "--no-memory", "claude"]).unwrap_err();
        assert!(
            err.contains("--memory cannot be combined with --no-memory"),
            "{err}"
        );

        let err = parse_args(&["launch", "--vault", "  ", "claude"]).unwrap_err();
        assert!(err.contains("--vault cannot be empty"), "{err}");
    }

    #[test]
    fn mcp_and_memory_subcommands_parse_and_validate() {
        assert!(matches!(
            parse_args(&["mcp", "--help"]),
            Ok(Command::McpHelp)
        ));
        assert!(matches!(
            parse_args(&["memory", "--help"]),
            Ok(Command::MemoryHelp)
        ));
        assert!(matches!(
            parse_args(&["memory", "mcp", "-h"]),
            Ok(Command::McpHelp)
        ));

        let Ok(Command::Mcp(opts)) = parse_args(&[
            "mcp",
            "--project",
            "/tmp/repo",
            "--vault",
            "/tmp/vault",
            "--require-env",
            "ENABLE_MEM",
        ]) else {
            panic!("expected mcp");
        };
        assert_eq!(opts.project_dir, PathBuf::from("/tmp/repo"));
        assert_eq!(opts.vault_dir, Some(PathBuf::from("/tmp/vault")));
        assert_eq!(opts.require_env.as_deref(), Some("ENABLE_MEM"));

        let Ok(Command::Memory(MemoryCommand::Mcp(opts))) =
            parse_args(&["memory", "mcp", "--project", "/tmp/repo"])
        else {
            panic!("expected memory mcp");
        };
        assert_eq!(opts.project_dir, PathBuf::from("/tmp/repo"));
        assert_eq!(opts.vault_dir, None);
        assert_eq!(opts.require_env, None);

        let Ok(Command::Memory(MemoryCommand::Brief {
            project_dir,
            vault_dir,
            max_chars,
        })) = parse_args(&["memory", "brief", "--max-chars", "4000"])
        else {
            panic!("expected memory brief");
        };
        assert_eq!(project_dir, PathBuf::from("/does/not/exist"));
        assert_eq!(vault_dir, None);
        assert_eq!(max_chars, 4000);

        let Ok(Command::Memory(MemoryCommand::Search {
            scope,
            limit,
            query,
            ..
        })) = parse_args(&[
            "memory", "search", "--scope", "global", "--limit", "5", "sqlite", "wal",
        ])
        else {
            panic!("expected memory search");
        };
        assert_eq!(scope, SearchScope::Global);
        assert_eq!(limit, 5);
        assert_eq!(query, "sqlite wal");

        let Ok(Command::Memory(MemoryCommand::Write {
            scope,
            kind,
            slug,
            title,
            summary,
            body,
            body_stdin,
            tags,
            links,
            expires_at,
            ..
        })) = parse_args(&[
            "memory",
            "write",
            "--scope",
            "project",
            "--kind",
            "decision",
            "--slug",
            "mcp-stdio",
            "--title",
            "MCP Stdio",
            "--summary",
            "Use stdio JSON-RPC.",
            "--body",
            "Full details.",
            "--tag",
            "mcp",
            "--tag",
            "stdio",
            "--link",
            "project:notes/ref.md",
            "--expires-at",
            "2030-01-01",
        ])
        else {
            panic!("expected memory write");
        };
        assert_eq!(scope, Scope::Project);
        assert_eq!(kind, Kind::Decision);
        assert_eq!(slug, "mcp-stdio");
        assert_eq!(title, "MCP Stdio");
        assert_eq!(summary, "Use stdio JSON-RPC.");
        assert_eq!(body.as_deref(), Some("Full details."));
        assert!(!body_stdin);
        assert_eq!(tags, vec!["mcp", "stdio"]);
        assert_eq!(links, vec!["project:notes/ref.md"]);
        assert_eq!(expires_at.as_deref(), Some("2030-01-01"));

        let err = parse_args(&[
            "memory",
            "write",
            "--kind",
            "note",
            "--slug",
            "a",
            "--title",
            "A",
            "--summary",
            "S",
            "--body",
            "B",
            "--body-stdin",
        ])
        .unwrap_err();
        assert!(
            err.contains("--body cannot be combined with --body-stdin"),
            "{err}"
        );

        let Ok(Command::Memory(MemoryCommand::Handoff(HandoffCommand::Create {
            title,
            summary,
            next_steps,
            files,
            from_agent,
            ..
        }))) = parse_args(&[
            "memory",
            "handoff",
            "create",
            "--title",
            "Finish wiring",
            "--summary",
            "CLI done",
            "--next",
            "Run tests",
            "--next",
            "Check lint",
            "--file",
            "crates/cli/src/cli.rs",
            "--from-agent",
            "claude",
        ])
        else {
            panic!("expected handoff create");
        };
        assert_eq!(title, "Finish wiring");
        assert_eq!(summary, "CLI done");
        assert_eq!(next_steps, vec!["Run tests", "Check lint"]);
        assert_eq!(files, vec!["crates/cli/src/cli.rs"]);
        assert_eq!(from_agent.as_deref(), Some("claude"));

        assert!(matches!(
            parse_args(&["memory", "handoff", "accept"]),
            Ok(Command::Memory(MemoryCommand::Handoff(
                HandoffCommand::Accept { id: None, .. }
            )))
        ));
        assert!(matches!(
            parse_args(&["memory", "handoff", "cancel", "h-123"]),
            Ok(Command::Memory(MemoryCommand::Handoff(
                HandoffCommand::Cancel { id: Some(ref id), .. }
            ))) if id == "h-123"
        ));
        assert!(matches!(
            parse_args(&["memory", "handoff", "list", "--all"]),
            Ok(Command::Memory(MemoryCommand::Handoff(
                HandoffCommand::List { all: true, .. }
            )))
        ));

        let err = parse_args(&["memory"]).unwrap_err();
        assert!(err.contains("missing memory subcommand"), "{err}");

        let err = parse_args(&["memory", "search"]).unwrap_err();
        assert!(err.contains("missing search query"), "{err}");

        let err = parse_args(&["memory", "read"]).unwrap_err();
        assert!(err.contains("missing page reference"), "{err}");

        let err = parse_args(&["memory", "delete"]).unwrap_err();
        assert!(err.contains("missing page reference"), "{err}");

        assert!(help_text().contains("install memory"));
        assert!(help_text().contains("uninstall memory"));
        assert!(help_text().contains("mcp [OPTIONS]"));
        assert!(help_text().contains("memory <subcommand>"));
        assert!(install_help_text().contains("--agent"));
        assert!(install_help_text().contains("--no-permissions"));
        assert!(install_help_text().contains("mcp(agent-memory/*)"));
        assert!(uninstall_help_text().contains("--dry-run"));
        assert!(uninstall_help_text().contains("--no-permissions"));
        assert!(launch_help_text().contains("--memory"));
        assert!(launch_help_text().contains("--no-memory"));
        assert!(launch_help_text().contains("--vault"));
        assert!(mcp_help_text().contains("memory_brief"));
        assert!(memory_help_text().contains("handoff create"));
    }

    #[test]
    fn install_and_uninstall_memory_cli_parsing() {
        let Ok(Command::InstallMemory(opts)) = parse_args(&["install", "memory"]) else {
            panic!("expected InstallMemory");
        };
        assert_eq!(opts.agents, InstallAgent::ALL.to_vec());
        assert_eq!(opts.vault_dir, None);
        assert_eq!(opts.bin_path, None);
        assert!(opts.include_rules);
        assert!(opts.include_permissions);
        assert!(opts.include_hooks);
        assert!(!opts.dry_run);

        let Ok(Command::InstallMemory(opts)) = parse_args(&[
            "install",
            "memory",
            "--agent",
            "agy,claude",
            "--agent",
            "claude",
            "--vault",
            "/tmp/v",
            "--bin",
            "/usr/local/bin/agent-manager",
            "--no-rules",
            "--no-permissions",
            "--no-hooks",
            "--dry-run",
        ]) else {
            panic!("expected InstallMemory with options");
        };
        assert_eq!(
            opts.agents,
            vec![InstallAgent::Antigravity, InstallAgent::Claude]
        );
        assert_eq!(opts.vault_dir, Some(PathBuf::from("/tmp/v")));
        assert_eq!(
            opts.bin_path,
            Some(PathBuf::from("/usr/local/bin/agent-manager"))
        );
        assert!(!opts.include_rules);
        assert!(!opts.include_permissions);
        assert!(!opts.include_hooks);
        assert!(opts.dry_run);

        assert!(matches!(
            parse_args(&["install", "--help"]),
            Ok(Command::InstallHelp)
        ));
        assert!(matches!(
            parse_args(&["install", "memory", "-h"]),
            Ok(Command::InstallHelp)
        ));
        assert!(matches!(
            parse_args(&["uninstall", "--help"]),
            Ok(Command::UninstallHelp)
        ));

        let Ok(Command::UninstallMemory(opts)) = parse_args(&[
            "uninstall",
            "memory",
            "--agent",
            "opencode",
            "--no-permissions",
            "--dry-run",
        ]) else {
            panic!("expected UninstallMemory");
        };
        assert_eq!(opts.agents, vec![InstallAgent::OpenCode]);
        assert!(opts.include_rules);
        assert!(!opts.include_permissions);
        assert!(opts.dry_run);

        let err = parse_args(&["install"]).unwrap_err();
        assert!(err.contains("missing install target"), "{err}");
        let err = parse_args(&["install", "unknown"]).unwrap_err();
        assert!(err.contains("unknown install target"), "{err}");
        let err = parse_args(&["install", "memory", "--agent", "bogus"]).unwrap_err();
        assert!(err.contains("invalid --agent"), "{err}");
        let err = parse_args(&["uninstall", "unknown"]).unwrap_err();
        assert!(err.contains("unknown uninstall target"), "{err}");

        // Passive lifecycle hook CLI parsing.
        assert!(matches!(
            parse_args(&[
                "memory",
                "hook",
                "session-start",
                "--agent",
                "agy",
                "--max-chars",
                "4000"
            ]),
            Ok(Command::Memory(MemoryCommand::Hook(
                HookCommand::SessionStart {
                    agent: InstallAgent::Antigravity,
                    max_chars: Some(4000),
                    ..
                }
            )))
        ));
        assert!(matches!(
            parse_args(&[
                "memory",
                "hook",
                "prompt",
                "--agent",
                "claude",
                "--max-chars",
                "900"
            ]),
            Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Prompt {
                agent: InstallAgent::Claude,
                max_chars: Some(900),
                ..
            })))
        ));
        assert!(matches!(
            parse_args(&["memory", "hook", "tool-use", "--agent", "agy"]),
            Ok(Command::Memory(MemoryCommand::Hook(HookCommand::ToolUse {
                agent: InstallAgent::Antigravity,
                ..
            })))
        ));
        assert!(matches!(
            parse_args(&[
                "memory",
                "hook",
                "capture",
                "--agent",
                "claude",
                "--event",
                "pre-compact"
            ]),
            Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Capture {
                agent: InstallAgent::Claude,
                ref event,
                ..
            }))) if event == "pre-compact"
        ));
    }
}
