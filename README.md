<div align="center">

<img src="assets/logo.png" alt="agent-manager" width="440">

<br>

**A local memory manager, tmux launcher, and read-only terminal monitor for AI coding agents — Claude Code, Antigravity CLI (`agy`), and OpenCode.**

[![CI](https://github.com/danielfnfaria/agent-monitor_rust/workflows/CI/badge.svg)](https://github.com/danielfnfaria/agent-monitor_rust/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/danielfnfaria/agent-monitor_rust)](https://github.com/danielfnfaria/agent-monitor_rust/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](Cargo.toml)

<br>

![agent-manager live demo](assets/demo.gif)

</div>

---

## Install

**Prebuilt binary (macOS & Linux):**

```sh
curl -fsSL https://raw.githubusercontent.com/danielfnfaria/agent-monitor_rust/main/install.sh | sh
```

**Or from source with Cargo (Rust 1.85+):**

```sh
cargo install --git https://github.com/danielfnfaria/agent-monitor_rust --locked
```

Then run from any project directory:

```sh
agent-manager install memory             # register the stdio MCP server + routing rules in Claude, Antigravity, and OpenCode
agent-manager launch claude              # launch inside tmux with live monitor footer
agent-manager --auto                     # attach the read-only TUI monitor to the active session
```

---

## Why this exists

Working across **Claude Code**, **Antigravity CLI (`agy`)**, and **OpenCode** creates two everyday friction points:

1. **Context amnesia across sessions and agents** — decisions, repository gotchas, personal rules, and in-progress work get lost when you clear context or switch CLIs.
2. **Blind execution during parallel sub-agents/swarms** — terminals either flood with tool output or go silent while background workers burn tokens.

`agent-manager` solves both in one fast, zero-network Rust binary:

- **Curated Markdown + SQLite FTS5 memory** — stores human-readable, Git-friendly `.md` pages (`_global/` + `projects/<repo>/`) and inter-agent handoffs in your own local vault, backed by a rebuildable SQLite WAL + FTS5 + tag + 1-hop link-graph index with Reciprocal Rank Fusion (RRF). **Zero-LLM, zero daemon, zero network.**
- **One-command MCP installation (`install memory`)** — registers the compact 5-tool stdio MCP server (`memory_brief`, `memory_search`, `memory_read`, `memory_write`, `memory_handoff`) and managed routing instructions directly in Claude Code, Antigravity CLI (`agy`), and OpenCode so memory works whether you launch agents directly or via `agent-manager launch`. Progressive disclosure (**L0/L1** summaries → **L2** full page) keeps token usage bounded.
- **Multi-platform live monitor** — watches **Claude Code**, **Antigravity CLI (`agy`)**, and **OpenCode** sessions with automatic active-session detection (`--auto`), animated pixel-art mascots (HD Kitty/iTerm2 graphics with half-block fallback), floating tmux popup, and live tmux status widget.
- **Zero interference with agent transcripts** — the monitor and launcher never write to agent transcript directories (`~/.claude/projects`, `~/.gemini/antigravity-cli`, or `~/.local/share/opencode`) and never open Antigravity SQLite WAL databases. Agent config files (`~/.claude.json`, `~/.claude/settings.json`, `~/.gemini/config/mcp_config.json`, `~/.gemini/antigravity-cli/settings.json`, `~/.config/opencode/opencode.json`, and managed rules) are edited only when you explicitly run `agent-manager install memory` or `uninstall memory`.
- **0.2% CPU overhead** — pure Rust TUI that skips redraws when idle (**0.08% CPU**).

---

## Usage

```sh
agent-manager                            # open the TUI monitor for the current directory's latest session
agent-manager monitor --auto             # explicit subcommand alias for the TUI monitor
agent-manager install memory             # register stdio agent-memory MCP + rules in Claude, Antigravity, and OpenCode
agent-manager uninstall memory           # cleanly remove stdio agent-memory MCP + managed rules
agent-manager launch claude              # launch in tmux with live monitor footer attached
agent-manager memory brief               # print the project's deterministic session briefing
agent-manager memory search "sqlite wal" # hybrid FTS5 + tags + link-graph RRF search
agent-manager memory web --open          # open the read-only loopback memory & effective-usage web UI
agent-manager mcp --project .            # run the 5-tool stdio MCP server directly
agent-manager --headless --duration 10   # text-only monitor summary without a TUI
```

```text
usage: agent-manager [monitor] [--auto] [--source auto|claude|antigravity|opencode] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]
       agent-manager install memory [--agent all|claude|agy|antigravity|opencode] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]
       agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]
       agent-manager launch [OPTIONS] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]
       agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]
       agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|path|web|handoff|hook> [OPTIONS]
       agent-manager tmux-toggle [PANE_ID]
       agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]
       agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]
       agent-manager --headless [--auto] [--source auto|claude|antigravity|opencode] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]
       agent-manager --help | --version
```

---

## Curated Memory & MCP (`memory` / `mcp`)

### Vault layout (`_global` + `projects/<slug>`)

All curated Markdown files live in a single local vault (default `$XDG_DATA_HOME/agent-manager/memory` or `~/.local/share/agent-manager/memory`, configurable via `--vault` or `config.toml`), keeping your working repositories untouched:

```text
~/.local/share/agent-manager/memory/
├── index.sqlite                  # derived WAL + FTS5 + tags + link-graph index (rebuildable)
├── usage.sqlite                  # local MCP/CLI usage telemetry (preserved across index rebuilds)
├── _global/                      # cross-project knowledge
│   ├── _rules/                   # durable personal preferences/rules (included in brief)
│   ├── patterns/                 # reusable engineering patterns
│   └── tools/                    # CLI/environment notes
└── projects/
    └── <project-id>/             # auto-derived from git origin URL (worktree-safe) or path hash
        ├── _rules/               # repo invariants (override _global/_rules on conflict)
        ├── decisions/            # architecture decisions (ADRs)
        ├── gotchas/              # subtle bugs and workarounds
        ├── notes/                # domain/architecture notes
        ├── _handoffs/            # inter-agent continuity batons (project-only)
        └── _checkpoints/         # isolated per-session passive hook snapshots (auto-pruned, excluded from FTS5)
```

- **Markdown is the source of truth.** Edit any `.md` file manually in your editor; `agent-manager` checks file `mtime`/size on read/search and incrementally syncs changes into `index.sqlite` in milliseconds.
- **Hybrid RRF retrieval (Zero-LLM):** `memory_search` fuses SQLite **FTS5 BM25** (with `unicode61 tokenchars '/'` so paths stay intact), **lexical tag/entity matching**, and **1-hop link-neighbor expansion** (`[[links]]` and `.md` links) via Reciprocal Rank Fusion (`k = 60`), applying a `1.5x` boost to the current project and never leaking pages from unrelated repositories.

### Compact 5-tool MCP server (`agent-manager mcp`)

| Tool | Purpose | Token profile |
| --- | --- | --- |
| `memory_brief` | Deterministic session briefing: pending handoff, project `_rules/`, global `_rules/`, and L0/L1 page index. | Bounded (`max_chars`, default `6000`, clamped `1500..=20000`) |
| `memory_search` | Hybrid RRF search across current project + `_global` (`scope: all\|project\|global`). | Returns compact L0/L1 snippets only |
| `memory_read` | Loads the full Markdown body (**L2**) for a single `project:...` or `global:...` reference. | On demand |
| `memory_write` | Atomically creates/updates a curated `.md` page (`scope` defaults to `"project"`) and updates SQLite. | Write payload only |
| `memory_handoff` | `create`, `accept`, `cancel`, or `list` project handoffs when pausing or switching agents (`claude` ↔ `agy` ↔ `opencode`). | Compact, project-scoped |

### CLI commands (`agent-manager memory`)

```sh
agent-manager memory path
agent-manager memory web [--port 7878] [--open] [--days 30]
agent-manager memory brief [--max-chars 6000]
agent-manager memory search [--scope all|project|global] [--limit 10] <query...>
agent-manager memory read project:decisions/mcp-stdio.md
agent-manager memory write --kind decision --slug mcp-stdio --title "Use stdio MCP" --summary "No daemon needed" --body "..."
agent-manager memory list [--scope all|project|global]
agent-manager memory delete project:notes/old-note.md
agent-manager memory reindex [--all]
agent-manager memory handoff create --title "Finish retry policy" --summary "Core wired, tests left" --next "Add backoff test"
agent-manager memory handoff list
agent-manager memory handoff accept [ID]
```

### Local Memory & Effective Usage Web UI (`agent-manager memory web`)

Launch a read-only, loopback-only (`127.0.0.1`) web dashboard with zero external network dependencies or CDN requests to inspect your memory vault and measure how effectively agents actually use it:

```sh
agent-manager memory web --open              # binds to http://127.0.0.1:7878 and opens your browser
agent-manager memory web --port 9000 --days 14
```

- **Effective Usage KPIs & Telemetry (`usage.sqlite`):** Tracks every MCP and CLI memory call (`brief`, `search`, `read`, `write`, `delete`, `handoff`) per project and agent (`claude`, `agy`, `opencode`, `cli`), computing effective coverage (% of active pages actually read), search hit rate, **search → read funnel conversion**, daily activity trends, and brief character budget efficiency.
- **Knowledge Gaps & Memory Health:** Surfaces zero-result queries agents searched for, never-read/cold pages, expired pages, orphan pages (0 links), and broken `[[links]]`.
- **Interactive Explorer, Live RRF Search & Knowledge Graph:** Browse and filter curated Markdown pages with clickable outgoing links and backlinks, test live hybrid RRF search (read-only without inflating usage metrics), inspect deterministic briefing budgets, and explore the interactive SVG link graph.
- **Read-Only Session Adoption Cross-Reference:** Inspects recent Claude Code, Antigravity CLI, and OpenCode sessions strictly read-only to measure session adoption rates per platform alongside inter-agent handoff acceptance and cycle times.

---

## Launching agents inside tmux (`agent-manager launch`)

Run Claude Code, Antigravity CLI (`agy`), or OpenCode inside tmux with a compact footer split running `agent-manager` attached specifically to that launched session. The launcher preserves your active shell environment and profile (e.g. `ACTIVE_PROFILE`, `GIT_SSH_COMMAND`, `AWS_*`, `KUBECONFIG`, `GH_TOKEN`) inside the new tmux pane and standalone session — overriding or unsetting stale variables from an already-running tmux server without mutating other sessions:

```sh
agent-manager launch claude                      # tmux split with live monitor footer (memory off by default)
agent-manager launch --memory claude             # ephemeral memory MCP + routing prompt for this session only
agent-manager launch --memory agy --model gemini-4-neon-high
agent-manager launch --memory opencode           # injects OPENCODE_CONFIG_CONTENT for this session only
agent-manager launch --no-memory claude          # explicitly disable even if enabled_by_default = true in config.toml
agent-manager launch --dry-run --memory agy      # preview planned tmux commands and memory wiring without side effects
agent-manager launch -w claude                   # inside tmux: open a new window instead of splitting in place
```

### Installing the stdio MCP server & passive hooks (`agent-manager install memory`)

Run once to safely register `agent-memory` (stdio JSON-RPC 2.0 via `agent-manager memory mcp --agent <name>`), unrestricted MCP tool allowlist permissions, passive lifecycle hooks (`SessionStart` briefing injection + `Stop`/`PreCompact`/`SessionEnd` per-session checkpointing with zero daemon), and managed routing instructions across your agents without overwriting existing settings:

```sh
agent-manager install memory                     # install MCP, permissions, hooks, and rules for claude, agy, and opencode
agent-manager install memory --agent agy         # install only for Antigravity CLI
agent-manager install memory --dry-run           # preview planned file edits without writing
agent-manager install memory --no-rules          # skip writing CLAUDE.md / AGENTS.md routing rules
agent-manager install memory --no-permissions    # skip adding unrestricted MCP tool allowlist entries
agent-manager install memory --no-hooks          # skip registering passive SessionStart/Stop/PreCompact/SessionEnd hooks
agent-manager uninstall memory                   # cleanly remove MCP entries, allowlist entries, hooks, and managed rules
```

| Agent | MCP config file (safe JSON merge) | Tool allowlist (`--no-permissions` skips) | Passive hooks (`--no-hooks` skips) | Routing instructions (`--no-rules` skips) |
| --- | --- | --- | --- | --- |
| **Claude Code** | `~/.claude.json` (`mcpServers.agent-memory`) | `~/.claude/settings.json` (`permissions.allow` += `mcp__agent-memory__*`) | `~/.claude/settings.json` (`SessionStart`, `Stop`, `PreCompact`, `SessionEnd`) | Managed block in `~/.claude/CLAUDE.md` |
| **Antigravity (`agy`)** | `~/.gemini/config/mcp_config.json` (`mcpServers.agent-memory`) | `~/.gemini/antigravity-cli/settings.json` (`permissions.allow` += `mcp(agent-memory/*)`) | `~/.gemini/config/plugins/agent-memory/hooks.json` (`SessionStart`, `Stop`) | `~/.gemini/config/plugins/agent-memory/{plugin.json,rules/AGENTS.md}` |
| **OpenCode** | `$XDG_CONFIG_HOME/opencode/opencode.json` (or `~/.config/opencode/opencode.json`, `mcp.agent-memory`) | `opencode.json` (`permission["agent-memory_*"] = "allow"`) | — (reads checkpoints via `memory_brief`) | Managed block in `AGENTS.md` alongside `opencode.json` |

Passive hooks run without an HTTP daemon and are concurrency-safe across parallel agent sessions: each session atomically writes only its own file under `projects/<project-id>/_checkpoints/<session-id>.md` (auto-pruned to the latest 8 checkpoints) and `SessionStart` injects recent checkpoints from other sessions together with pending handoffs, rules, and the L0/L1 index.

When registered globally, `agent-manager memory mcp` resolves the active project dynamically from the process working directory, MCP `initialize` roots, or the optional `project_dir` tool argument. `agent-manager launch` automatically detects global installation and skips duplicate MCP injection; for Claude Code and OpenCode, `launch --memory` still supports ephemeral per-session fallback when not globally installed.

### Tmux shortcuts registered automatically by `launch`

All shortcuts use your tmux **prefix** (`Ctrl+b` by default). Default keys are only bound when unbound or already pointing to `agent-manager`, never clobbering existing bindings:

| Shortcut (default tmux prefix = `Ctrl+b`) | Action | Customize / Disable |
| --- | --- | --- |
| `prefix + a` (`Ctrl+b` then `a`) | Toggle the bottom footer monitor split on/off | `--toggle-key KEY` / `--no-toggle-key` |
| `prefix + A` (`Ctrl+b` then `Shift+a`) | Open the **floating agent-flow popup** (`--boxes-only`; press `b` inside for logs, `q` or `Esc` to close) | `--popup-key KEY` / `--no-popup-key` |
| `prefix + b` (`Ctrl+b` then `b`) | Toggle the **tmux status bar** on/off for the current session | `--status-key KEY` / `--no-status-key` |

To enable the floating popup, status bar widget, and status bar toggle on **every** tmux session (even without `agent-manager launch`), add to `~/.tmux.conf`:

```tmux
bind-key A run-shell -b 'agent-manager tmux-popup -c "#{client_name}" "#{pane_id}"'
bind-key b if-shell -F '#{==:#{status},off}' 'set-option status on' 'set-option status off'
set -g status-interval 2
set -ag status-right ' #(agent-manager tmux-status --pane "#{pane_id}" --project "#{pane_current_path}") '
```

The live `tmux-status` widget renders the Fluxo B agent flow, accumulated session tokens, and read-only curated memory status (`mem ✓`/`mem ○`/`mem off`, live session reads/searches `↓N` and writes `↑N`, total vault notes `N notes`, and pending handoffs `⚑N`). Pass `--no-session` or `--no-memory` to hide either segment, or `--vault DIR` to point at a custom memory vault.

---

## Monitor behavior & keyboard shortcuts

- `--auto` resolves symlinks, walks up to the repository root (stopping at `.git` and strictly below `$HOME`), and prioritizes actively running sessions over idle ones.
- `--source auto` (default) compares the latest Claude Code, Antigravity CLI, and OpenCode sessions for the target project.
- `--follow` hot-swaps the panel cleanly across session resets (`/clear` in Claude Code, `/new` in Antigravity CLI or OpenCode). Enabled by default under `launch` (disable with `--no-follow`).
- `--stats` prints the panel's average CPU usage (`getrusage` over wall time) on exit.

| Key | Action |
| --- | --- |
| `q`, `Esc`, `Ctrl+C` | Quit |
| `b` | Toggle **boxes-only** HUD vs. **full view** (title bar, legend, event log, status bar) |
| `l` | Toggle session title on the top border in boxes-only mode |
| `a`, `s`, `d` | Align graph boxes left, center, or right |
| `p` | Pause or resume event log scrolling |
| `[` `]` / `{` `}` | Resize the graph/log divider by 1 or 5 lines (also supports mouse drag) |
| `/` | Open the panel command console (`color <name>\|default\|auto`, `follow [on\|off]`, `fit`) |
| `?` | Toggle shortcuts help |

---

## Configuration & Theme

Create `$XDG_CONFIG_HOME/agent-manager/config.toml` (defaults to `~/.config/agent-manager/config.toml`):

```toml
frame_rate = 6

[view]
boxes_only = true      # false to start with the event log visible
bars = false           # true to show the platform title bar and status bar in log mode
align = "left"         # "left" | "center" | "right"
border_info = true     # false to hide the session name on the top border

[memory]
enabled_by_default = false                  # true to turn on --memory automatically in `launch`
# vault_dir = "/path/to/custom/memory-vault" # optional override for the Markdown + SQLite vault
```

Run `agent-manager --help` to see all available `[themes.<name>]` color keys (named ANSI colors or `#rrggbb` hex).

---

## Architecture & design principles

### Rules that do not bend

- **Strictly read-only over agent transcripts and runtime data.** The monitor and launcher never create, modify, or delete anything under `~/.claude`, `~/.gemini/antigravity-cli`, or `~/.local/share/opencode` (and never open Antigravity's SQLite WAL databases). Enforced by static source audits and runtime non-interference tests. User-level agent config files are edited exclusively when explicitly invoked via `agent-manager install memory` / `uninstall memory`.
- **Zero outbound network access.** `monitor-domain`, `monitor`, `memory`, and `cli` have zero network crates and no `std::net` (verified statically and at runtime under `sandbox-exec (deny network*)`). The optional `memory-web` dashboard lives in its own isolated crate binding strictly to loopback `127.0.0.1` using only `std::net::TcpListener` with zero external HTTP/network crates.
- **No invented progress / missing fields stay unknown.** Color is never the sole carrier of state.
- **Accurate token accounting.** Deduplicates repeated `message.id` usage entries instead of double-counting streaming lines.

### Workspace layout

Five modular crates enforcing strict boundaries at compile and lint time:

| Crate | Responsibility | Invariants |
| --- | --- | --- |
| `crates/monitor-domain/` | Monitor events, fold, tree, session, log, state. | **Pure**: no I/O, no clock, no terminal (`clippy.toml` + `dependency_direction` test). |
| `crates/monitor/` | Strictly read-only transcript observer, discovery, session memory-adoption scanner, headless summary, config, and TUI. | **Read-only** static audit over `crates/monitor/src`. |
| `crates/memory/` | Curated Markdown vault (`_global` + `projects/<id>`), SQLite WAL/FTS5/graph index, persistent usage telemetry (`usage.sqlite`), analytics, deterministic briefing, handoffs, agent config installer/uninstaller, and 5-tool stdio MCP server. | Zero network, zero external LLM calls; writes strictly inside vault except when explicitly running `install`/`uninstall`. |
| `crates/memory-web/` | Isolated loopback-only (`127.0.0.1`) HTTP/1.1 server and offline embedded SPA for inspecting memory and effective usage. | Zero external network crates, zero outbound sockets, strictly read-only APIs (`GET`/`HEAD` only). |
| `crates/cli/` | `agent-manager` binary, unified CLI parser, `launch [--memory]` tmux orchestration, `tmux-*` helpers, and `memory`/`mcp` commands. | Thin orchestration over `monitor`, `memory`, and `memory-web`. |

---

## Development

```sh
cargo fmt --all --check    # formatting check
./scripts/lint.sh          # clippy (-D warnings) for monitor-domain and full workspace
cargo test --workspace     # full test suite
cargo build --release --locked
cargo install --path crates/cli --locked --force
```

## License

[MIT](LICENSE) © Daniel Faria
