use super::{
    DEFAULT_LAUNCH_LOG_LINES, DEFAULT_MD_POPUP_HEIGHT, DEFAULT_MD_POPUP_WIDTH,
    DEFAULT_MEMORY_SEARCH_LIMIT, DEFAULT_POPUP_HEIGHT, DEFAULT_POPUP_WIDTH,
    DEFAULT_STATUS_MAX_DOTS, DEFAULT_TERM_POPUP_HEIGHT, DEFAULT_TERM_POPUP_WIDTH, INSTALL_USAGE,
    LAUNCH_USAGE, MCP_USAGE, MEMORY_USAGE, NAME, TMUX_OPEN_USAGE, TMUX_POPUP_USAGE,
    TMUX_STATUS_USAGE, TMUX_TERM_USAGE, UNINSTALL_USAGE, USAGE,
};
use memory::{DEFAULT_BRIEF_MAX_CHARS, DEFAULT_CHECKPOINT_MAX_AGE_DAYS};
use memory_web::DEFAULT_WEB_PORT;
use monitor::tui::config::{DEFAULT_FRAME_RATE, MAX_FRAME_RATE, MIN_FRAME_RATE};

const HELP_SUBCOMMANDS: &str = "\
Subcommands:\n\
\x20 install memory [OPTS]  register the stdio `agent-memory` MCP server and routing rules in\n\
\x20                        Claude Code, Antigravity CLI, OpenCode, and Codex CLI user config files\n\
\x20                        (run `agent-manager install --help` for options)\n\
\x20 uninstall memory [OPTS] remove the `agent-memory` MCP entry and managed routing rules\n\
\x20                        from user agent config files (preserving all other settings)\n\
\x20 launch <agent>         launch claude, agy (antigravity), opencode, or codex in tmux with a\n\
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
\x20 tmux-term [OPTIONS]    toggle a persistent floating shell terminal popup inheriting the active\n\
\x20                        pane/session profile (bound to prefix + t by launch; detach keeps jobs running)\n\
\x20 tmux-open [OPTIONS]    open a clicked or cursor-selected .md/.markdown link in a glow popup\n\
\x20                        (bound to Ctrl+Click and copy-mode-vi `o` by launch)\n\
\x20 tmux-status [OPTIONS]  print a compact Fluxo B agent flow widget for tmux status-right\n\
\x20                        (enabled automatically by launch; toggle status bar with prefix + b)\n\
\n\
TARGET (optional): path of a .jsonl transcript / opencode.db, or a session identifier.\n\
Without a target, observes the most recent session of the current directory.\n\
\n\
Target options:\n\
\x20 --auto          automatically detect the active source and best matching session for\n\
\x20                 the current directory (or --project) and attach immediately\n\
\x20 --source KIND   session source: auto (default), claude, antigravity, opencode, or codex\n\
\x20 --file PATH     .jsonl transcript or opencode.db to observe\n\
\x20 --session ID    session identifier\n\
\x20 --project DIR   working path of the project (its most recent session)\n\
\x20 --root DIR      data directory (default: $CLAUDE_CONFIG_DIR or $HOME/.claude, $HOME/.gemini/antigravity-cli, $HOME/.local/share/opencode, $CODEX_HOME or $HOME/.codex); only read\n";

const HELP_HEADLESS_AND_SHORTCUTS: &str = "\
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
The panel requires an interactive terminal; without one, it refuses to open (use --headless).\n";

pub fn help_text() -> String {
    format!(
        "agent-manager {version}: read-only terminal panel for a Claude Code,\n\
         Antigravity CLI, OpenCode, or Codex CLI session and its sub-agents.\n\
         \n\
         {USAGE}\n\
         \n\
         {HELP_SUBCOMMANDS}\n\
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
         {HELP_HEADLESS_AND_SHORTCUTS}\n\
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
         \x20                    effort, dim, bar_background, bar_claude, bar_antigravity, bar_opencode, bar_codex, bar_text.\n\
         \x20                    Without a theme, the panel inherits the terminal's colors (the title\n\
         \x20                    bar uses magenta for Claude, blue for Gemini/Antigravity, green for\n\
         \x20                    OpenCode, cyan for Codex, and the status bar uses black). For an exact shade, declare it:\n\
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
         \x20 claude    ~/.claude.json or $CLAUDE_CONFIG_DIR/.claude.json (mcpServers.agent-memory)\n\
         \x20           + ~/.claude/settings.json or $CLAUDE_CONFIG_DIR/settings.json (permissions.allow + passive SessionStart/UserPromptSubmit/PostToolUse/Stop/PreCompact/SessionEnd hooks)\n\
         \x20           + ~/.claude/CLAUDE.md or $CLAUDE_CONFIG_DIR/CLAUDE.md\n\
         \x20 agy       ~/.gemini/config/mcp_config.json (mcpServers.agent-memory)\n\
         \x20           + ~/.gemini/antigravity-cli/settings.json (permissions.allow += mcp(agent-memory/*))\n\
         \x20           + ~/.gemini/config/plugins/agent-memory/{{plugin.json,hooks.json,rules/AGENTS.md}}\n\
         \x20 opencode  $XDG_CONFIG_HOME/opencode/opencode.json (mcp.agent-memory + permission.agent-memory_*=allow)\n\
         \x20           + AGENTS.md\n\
         \x20 codex     ~/.codex/config.toml (mcp_servers.agent-memory)\n\
         \x20           + ~/.codex/hooks.json (passive SessionStart/Stop hooks)\n\
         \x20           + ~/.codex/AGENTS.md\n\
         \n\
         Options:\n\
         \x20 --agent LIST      target agent(s): all (default), claude, agy, antigravity, opencode, codex\n\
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
         \x20 --agent LIST      target agent(s): all (default), claude, agy, antigravity, opencode, codex\n\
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
        "agent-manager launch: open Claude Code, Antigravity CLI (agy), OpenCode, or Codex CLI\n\
         inside tmux with a compact footer split running agent-manager attached to that session.\n\
         \n\
         {LAUNCH_USAGE}\n\
         \n\
         Agents:\n\
         \x20 claude               Claude Code CLI (`claude`)\n\
         \x20 agy, antigravity     Antigravity CLI (`agy`)\n\
         \x20 opencode             OpenCode CLI (`opencode`)\n\
         \x20 codex                OpenAI Codex CLI (`codex`)\n\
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
         \x20 prefix + t           toggle a persistent floating shell terminal popup inheriting the active profile (`Esc Esc` / `prefix + t` / `prefix + d` hides while commands keep running; single `Esc` stays in vim/TUI apps; `exit` or `Ctrl+d` closes)\n\
         \x20 prefix + b           toggle the tmux status bar on/off\n\
         \x20 Ctrl+Click           open clicked .md / .markdown link or path in a glow popup (`Esc` or `q` to close)\n\
         \x20 copy-mode-vi `o`     open .md / .markdown link or path under cursor in a glow popup (`Esc` or `q` to close)\n\
         \n\
         Tmux config template (optional user override):\n\
         \x20 $XDG_CONFIG_HOME/agent-manager/tmux.conf (or ~/.config/agent-manager/tmux.conf)\n\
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
         \x20 --agent NAME         agent label recorded in usage telemetry (claude, agy, opencode, codex, etc.)\n\
         \x20 -h, --help           show this help\n\
         \n\
         Exposed tools: memory_brief, memory_search, memory_read, memory_write, memory_handoff, memory_feedback, memory_sessions, memory_session_read.\n\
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
         \x20     run hybrid FTS5 + tag/link search with salience decay and reinforcement (default limit {DEFAULT_MEMORY_SEARCH_LIMIT})\n\
         \x20 read [--project DIR] [--vault DIR] <REF>\n\
         \x20     print the full rendered Markdown of a page reference\n\
         \x20 write [--project DIR] [--vault DIR] [--scope project|global]\n\
         \x20       --kind KIND --slug SLUG --title TITLE --summary SUMMARY\n\
         \x20       [--body TEXT | --body-stdin] [--tag TAG]... [--link LINK]... [--expires-at DATE] [--pinned]\n\
         \x20     create or update a curated memory page and print its canonical reference\n\
         \x20 delete [--project DIR] [--vault DIR] <REF>\n\
         \x20     delete a memory page by reference\n\
         \x20 list [--project DIR] [--vault DIR] [--scope all|project|global]\n\
         \x20     list curated pages in the project and/or global scope\n\
         \x20 reindex [--project DIR] [--vault DIR] [--all]\n\
         \x20     rebuild the SQLite FTS5 index from Markdown files on disk\n\
         \x20 feedback [--project DIR] [--vault DIR] [--note TEXT] <REF> <helpful|stale|wrong>\n\
         \x20     record quality feedback on a curated memory page to tune search salience\n\
         \x20 prune [--project DIR] [--vault DIR] [--scope all|project|global] [--checkpoint-days N] [--dry-run]\n\
         \x20     remove expired non-pinned pages and cold checkpoints (default >{DEFAULT_CHECKPOINT_MAX_AGE_DAYS}d) and list stale candidates\n\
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
         \x20 hook session-start --agent <claude|agy|codex> [--vault DIR] [--max-chars N]\n\
         \x20     passive SessionStart hook: prunes cold checkpoints (>30d) and prints briefing injection JSON\n\
         \x20 hook prompt --agent <claude|agy|codex> [--vault DIR] [--max-chars N]\n\
         \x20     passive UserPromptSubmit / PreInvocation hook: silently logs prompt to checkpoint; injects only on `reload context` or 1st-turn fallback\n\
         \x20 hook tool-use --agent <claude|agy|codex> [--vault DIR]\n\
         \x20     passive PostToolUse hook: records redacted, size-bounded tool inputs/outputs into isolated per-session checkpoint\n\
         \x20 hook capture --agent <claude|agy|codex> [--event stop|pre-compact|session-end] [--vault DIR]\n\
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

pub fn tmux_term_help_text() -> String {
    format!(
        "agent-manager tmux-term: toggle a persistent floating shell terminal popup scoped to\n\
         the active tmux pane/session and inheriting its shell profile environment.\n\
         Pressing `Esc` twice quickly (`Esc Esc`), the shortcut again, or `prefix + d` hides\n\
         the popup while long-running commands (such as `terraform apply`) continue running in\n\
         the background (single `Esc` forwards immediately to vim and TUI apps); `exit` or\n\
         `Ctrl+d` terminates the shell and closes the popup.\n\
         \n\
         {TMUX_TERM_USAGE}\n\
         \n\
         Options:\n\
         \x20 -W, --width W        popup width in columns or percent (default {DEFAULT_TERM_POPUP_WIDTH})\n\
         \x20 -H, --height H       popup height in rows or percent (default {DEFAULT_TERM_POPUP_HEIGHT})\n\
         \x20 -c, --client CLIENT  target tmux client (e.g. `#{{client_name}}` from a keybinding)\n\
         \x20 --cwd DIR            initial working directory when creating the persistent shell\n\
         \x20 -h, --help           show this help\n\
         \n\
         ~/.tmux.conf example:\n\
         \x20 bind-key t run-shell -b 'agent-manager tmux-term -c \"#{{client_name}}\" \"#{{pane_id}}\"'\n"
    )
}

pub fn tmux_open_help_text() -> String {
    format!(
        "agent-manager tmux-open: open a Markdown (`.md` / `.markdown`) OSC 8 hyperlink\n\
         or plain-text path/URL in a floating tmux popup rendered with `glow -p`.\n\
         Non-Markdown targets are ignored silently; a status-line notice is shown if `glow`\n\
         is not installed in PATH.\n\
         \n\
         {TMUX_OPEN_USAGE}\n\
         \n\
         Options:\n\
         \x20 --hyperlink URL      OSC 8 hyperlink under mouse/cursor (e.g. `#{{mouse_hyperlink}}`)\n\
         \x20 --word TEXT          plain-text word under mouse/cursor (e.g. `#{{mouse_word}}`)\n\
         \x20 --cwd DIR            pane working directory for relative paths (e.g. `#{{pane_current_path}}`)\n\
         \x20 -W, --width W        popup width in columns or percent (default {DEFAULT_MD_POPUP_WIDTH})\n\
         \x20 -H, --height H       popup height in rows or percent (default {DEFAULT_MD_POPUP_HEIGHT})\n\
         \x20 -c, --client CLIENT  target tmux client (e.g. `#{{client_name}}`)\n\
         \x20 -h, --help           show this help\n\
         \n\
         ~/.tmux.conf example:\n\
         \x20 set-option -as terminal-features ',*:hyperlinks'\n\
         \x20 bind-key -n C-MouseDown1Pane run-shell -b 'agent-manager tmux-open -c \"#{{client_name}}\" --hyperlink \"#{{mouse_hyperlink}}\" --word \"#{{mouse_word}}\" --cwd \"#{{pane_current_path}}\"'\n"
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
         \x20 --source KIND        session source: auto (default), claude, antigravity, opencode, or codex\n\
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
