//! `agent-manager` command line (14.1): argument parsing and help text. Pure
//! function: does not read the environment nor touch disk, so the unit tests
//! cover everything without spawning a process.

use monitor::discovery::{Request, SourceChoice};
use monitor::headless;
use monitor::tui::config::{DEFAULT_FRAME_RATE, MAX_FRAME_RATE, MIN_FRAME_RATE};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NAME: &str = "agent-manager";

/// Usage summary: goes to `stderr` along with the argument error (code 2).
pub const USAGE: &str = "usage: agent-manager [monitor] [--auto] [--source auto|claude|antigravity|opencode] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]\n       agent-manager launch [OPTIONS] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]\n       agent-manager tmux-toggle [PANE_ID]\n       agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]\n       agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--color state|model|none] [--max-dots N]\n       agent-manager --headless [--auto] [--source auto|claude|antigravity|opencode] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]\n       agent-manager --help | --version";

pub const LAUNCH_USAGE: &str = "usage: agent-manager launch [-H|--height N] [--no-auto-resize] [--no-follow] [--boxes-only] [-w|--new-window] [--in-place|--here] [--toggle-key KEY | --no-toggle-key] [--popup-key KEY | --no-popup-key] [--term-key KEY | --no-term-key] [--status-key KEY | --no-status-key] [--session-name NAME] [--log-lines N] [--tmux-status | --no-tmux-status] [--dry-run] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]";

pub const TMUX_TOGGLE_USAGE: &str = "usage: agent-manager tmux-toggle [PANE_ID]";

pub const TMUX_POPUP_USAGE: &str =
    "usage: agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]";

pub const TMUX_STATUS_USAGE: &str = "usage: agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--color state|model|none] [--max-dots N]";

/// Default number of visible log lines in the tmux footer.
pub const DEFAULT_LAUNCH_LOG_LINES: u16 = 5;
/// Default floating popup dimensions for `agent-manager tmux-popup`.
pub const DEFAULT_POPUP_WIDTH: &str = "85%";
pub const DEFAULT_POPUP_HEIGHT: &str = "55%";
/// Default maximum sub-agent dots rendered by `agent-manager tmux-status`.
pub const DEFAULT_STATUS_MAX_DOTS: usize = 8;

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
    pub color: StatusColorMode,
    pub max_dots: usize,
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
    LaunchHelp,
    TmuxPopupHelp,
    TmuxStatusHelp,
    Version,
    /// Opens the panel (the main command).
    Panel(Target, PanelOptions),
    /// Mode without a panel: prints a summary per round.
    Headless(Target, headless::Config),
    /// Launches an agent CLI inside tmux with an attached monitor footer split.
    Launch(LaunchOptions),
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
         \x20 launch <agent>         launch claude, agy (antigravity), or opencode in tmux with a\n\
         \x20                        footer split running agent-manager attached to that session\n\
         \x20                        (run `agent-manager launch --help` for launch options)\n\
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
        "agent-manager tmux-status: print a compact, read-only Fluxo B agent flow widget\n\
         for the tmux status bar (e.g. `agy ◉┈●●○`), printing nothing when no session\n\
         exists for the target project.\n\
         \n\
         {TMUX_STATUS_USAGE}\n\
         \n\
         Glyphs (shape always carries state; color reinforces it):\n\
         \x20 ◉  main session busy        ●  sub-agent running\n\
         \x20 ○  main idle / sub-agent done\n\
         \x20 ✕  sub-agent interrupted    ?  sub-agent unknown\n\
         \x20 ┈  delegation connector between tree depths\n\
         \n\
         Options:\n\
         \x20 --pane PANE_ID       tmux pane ID (reads launch binding or pane_current_path)\n\
         \x20 --project DIR        project directory to inspect (defaults to pane path or cwd)\n\
         \x20 --source KIND        session source: auto (default), claude, antigravity, or opencode\n\
         \x20 --root DIR           override data root directory (read-only)\n\
         \x20 --color MODE         dot coloring: state (default), model, or none\n\
         \x20 --max-dots N         maximum sub-agent dots before `+N` overflow (default {DEFAULT_STATUS_MAX_DOTS})\n\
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
    if args.peek().map(String::as_str) == Some("launch") {
        let _ = args.next();
        return parse_launch(args, current_dir);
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
    let mut color = StatusColorMode::State;
    let mut max_dots = DEFAULT_STATUS_MAX_DOTS;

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
            "--color" => {
                color = parse_status_color(&value()?)?;
            }
            "--max-dots" => {
                max_dots = parse_positive_u16("--max-dots", &value()?, TMUX_STATUS_USAGE)? as usize;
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
        color,
        max_dots,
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
    let tmux_status = !no_tmux_status;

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
        dry_run,
    }))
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
        assert_eq!(o.color, StatusColorMode::State);
        assert_eq!(o.max_dots, DEFAULT_STATUS_MAX_DOTS);

        let Ok(Command::TmuxStatus(o)) = parse_args(&[
            "tmux-status",
            "--pane",
            "%7",
            "--project",
            "/tmp/repo",
            "--source",
            "agy",
            "--color",
            "model",
            "--max-dots",
            "6",
        ]) else {
            panic!("expected tmux-status");
        };
        assert_eq!(o.pane_id.as_deref(), Some("%7"));
        assert_eq!(o.project, Some(PathBuf::from("/tmp/repo")));
        assert_eq!(o.source, SourceChoice::Antigravity);
        assert_eq!(o.color, StatusColorMode::Model);
        assert_eq!(o.max_dots, 6);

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
}
