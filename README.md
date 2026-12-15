<div align="center">

<img src="assets/logo.png" alt="agent-manager" width="440">

<br>

**A local curated memory engine, tmux orchestrator, and strictly read-only terminal monitor for AI coding agents — Claude Code, Antigravity CLI (`agy`), OpenCode, and OpenAI Codex CLI (`codex`).**

[![CI](https://github.com/danielfnfaria/agent-manager/workflows/CI/badge.svg)](https://github.com/danielfnfaria/agent-manager/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/danielfnfaria/agent-manager)](https://github.com/danielfnfaria/agent-manager/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](Cargo.toml)
[![Network](https://img.shields.io/badge/outbound%20network-zero-7dd89d.svg)](#architecture--non-negotiable-invariants)

[Install](#install) · [Architecture & Memory Flow](#architecture--memory-flow) · [Curated Memory & Web UI](#curated-memory-engine-memory--mcp) · [Tmux & Status Bar](#tmux-orchestration--live-status-bar) · [Live Monitor](#read-only-live-monitor) · [Tools & Tech Stack](#tools--tech-stack)

<br>

![agent-manager live demo](assets/demo.gif)

</div>

---

## Why `agent-manager` exists

Working across **Claude Code**, **Antigravity CLI (`agy`)**, **OpenCode**, and **Codex CLI (`codex`)** creates two everyday bottlenecks:

1. **Context amnesia across sessions and CLIs** — architecture decisions, subtle gotchas, repo invariants, and in-progress work vanish every time you `/clear`, compact, or switch between agents.
2. **Blind execution during parallel sub-agents & swarms** — terminals either flood with raw tool chatter or go completely silent while background workers consume tokens.

`agent-manager` solves both in a **single, zero-network Rust binary** with **zero external LLM calls** and **zero background daemons**:

- **Curated Markdown + SQLite FTS5 memory** — Git-friendly `.md` pages (`_global/` + `projects/<slug>/`), inter-agent handoffs, and atomic passive session checkpoints backed by a rebuildable SQLite WAL + FTS5 + tag + 1-hop `[[link]]` graph index fused with **Reciprocal Rank Fusion (`k = 60`)**.
- **One-command MCP + hooks setup (`install memory`)** — registers the compact 8-tool stdio MCP server (`memory_brief`, `memory_search`, `memory_read`, `memory_write`, `memory_handoff`, `memory_feedback`, `memory_sessions`, `memory_session_read`), unrestricted tool allowlists, passive lifecycle hooks (`SessionStart`, `UserPromptSubmit`/`PreInvocation`, `PostToolUse`, `Stop`, `PreCompact`, `SessionEnd`), and managed routing rules across Claude Code, Antigravity CLI, OpenCode, and Codex CLI.
- **Offline Memory & Effective-Usage Web UI (`memory web`)** — a loopback-only (`127.0.0.1`) dashboard with zero external network calls to explore your vault, inspect the interactive `[[link]]` knowledge graph, audit knowledge gaps, and measure real search → read adoption.
- **Tmux workspace orchestration (`launch`, `tmux-status`, `tmux-popup`)** — launches agents inside tmux while preserving your active shell profile, attaches a live boxes-only HUD footer, exposes a one-line status bar widget with agent flow + memory counters, and binds a floating popup overlay.
- **Strictly read-only live monitor (`0.08%` idle CPU)** — observes Claude Code, Antigravity CLI (`agy`), OpenCode, and Codex CLI sessions with `--auto` discovery, `--follow` session reset hot-swapping, and animated pixel-art mascots (Kitty/iTerm2 graphics with half-block fallback) without ever touching agent transcript files.

---

## Install

**Prebuilt binary (macOS & Linux):**

```sh
curl -fsSL https://raw.githubusercontent.com/danielfnfaria/agent-manager/main/install.sh | sh
```

The installer also installs [`glow`](https://github.com/charmbracelet/glow) (if not already present) so `Ctrl+Click` on `.md` links in tmux opens rendered Markdown popups out of the box — using Homebrew on macOS (with GitHub Release fallback) and the official prebuilt binary on Linux. Set `INSTALL_GLOW=0` to skip installing `glow`, or `GLOW_VERSION=v2.1.1` to pin a version.

**Or build from source with Cargo (Rust 1.85+):**

```sh
cargo install --git https://github.com/danielfnfaria/agent-manager --locked
```

Then run from any repository:

```sh
agent-manager install memory             # register stdio MCP, allowlists, passive hooks & routing rules
agent-manager launch --memory claude     # launch in tmux with live footer HUD + memory active
agent-manager memory web --open          # inspect vault, knowledge graph & effective usage at 127.0.0.1:7878
agent-manager --auto                     # attach the read-only TUI monitor to the active session
```

---

## Architecture & Memory Flow

Every component enforces hard boundaries between the **Curated Memory Engine** (`crates/memory` + `crates/memory-web`) and the **Strictly Read-Only Monitor & Tmux Orchestrator** (`crates/monitor-domain` → `crates/monitor` → `crates/cli`):

![System Architecture and Curated Memory Flow](assets/architecture-memory-flow.png)

### How memory flows through a session

1. **Session start (`SessionStart` hook + `memory_brief`)** — runs bounded cleanup of cold checkpoints (`>30d`) and compiles a deterministic briefing once per session inside a strict character budget (`max_chars`, default `6,000`): pending cross-agent handoffs, recent sibling session checkpoints (with `session_id` and `turn_count`), project `_rules/` (which override `_global/_rules/`), and a compact **L0/L1** index of curated pages.
2. **Silent prompt capture & on-demand reload (`UserPromptSubmit` / `PreInvocation` hook)** — on normal turns (gated on `invocationNum == 0` in Antigravity), silently appends the turn prompt and any detected durable PT-BR/EN preference into the session's isolated multi-turn checkpoint (preserving prior completed or interrupted turns) and returns `{}` (zero per-turn recall spam). Injects context only on an explicit `reload context` / `recarregar contexto` prompt (e.g. after compaction) or as a one-time 1st-turn fallback if `SessionStart` did not deliver a briefing for that session.
3. **Targeted on-demand recall & cross-agent session continuity (`memory_search` → `memory_read` / `memory_sessions` → `memory_session_read` → `memory_feedback`)** — during the session, the agent queries curated memory on demand via hybrid **Zero-LLM RRF search** (combining SQLite **FTS5 BM25**, exact tag/entity matching, and **1-hop `[[link]]` graph neighbors** with a `1.5×` project-scope boost), modulated by temporal decay (`exp(-λ·age)`), usage reinforcement from `usage.sqlite`, and page feedback (`helpful`/`stale`/`wrong`). Pass `include_sessions: true` to `memory_search` to also search session checkpoints via FTS5, or call `memory_sessions` (`scope: "project" | "workspace" | "all"`) and `memory_session_read` (`session_id` or `latest: true`, configurable `turns` and `max_chars`) to resume prior sessions 100% via MCP without reading raw transcript files from disk. Rules (`_rules/`) and `pinned: true` pages are exempt from age decay.
4. **Durable capture & vault hygiene (`memory_write`, `memory_handoff`, `memory prune`)** — curated decisions, gotchas, rules, and notes are written atomically as `.md` files (with optional `--pinned` / `expires_at`) and synced incrementally into `index.sqlite` in milliseconds. When pausing or switching between `claude`, `agy`, `opencode`, and `codex`, `memory_handoff` leaves a structured project baton, and `memory prune` removes expired non-pinned pages and cold checkpoints while surfacing stale/wrong pages for review.
5. **Passive multi-turn tool & session continuity (`PostToolUse` + `Stop` / `PreCompact` / `SessionEnd` hooks)** — `PostToolUse` records secret-redacted, size-bounded tool inputs/outputs and edited files onto the active turn, and `Stop`/`PreCompact`/`SessionEnd` merge up to 20 chronological turns and detected preference fallbacks into each session's own isolated file under `projects/<id>/_checkpoints/<session-id>.md` (concurrency-safe across parallel sessions, auto-pruned to the latest 24, indexed in a separate `sessions_fts` table so curated search stays clean unless `include_sessions: true`). Secret redaction strips private keys, Bearer/Basic auth headers, API tokens/JWTs, sensitive query params (`sig=`, `token=`, `api_key=`, `key=`), and Power Automate/Logic Apps/Teams/Slack/Discord webhook signatures before persisting or returning content.
6. **Effective-usage analytics (`usage.sqlite` → `memory web`)** — every MCP and CLI memory call is logged locally (kept separate from `index.sqlite` so index rebuilds never wipe history) to measure real coverage, search hit rate, search → read conversion, and knowledge gaps.

---

## Curated Memory Engine (`memory` / `mcp`)

### Why Markdown + SQLite FTS5 instead of a cloud or LLM daemon?

- **Markdown is the source of truth.** Edit, review, or back up your vault with any editor or Git workflow. On read/search, `agent-manager` checks file `mtime`/size and incrementally syncs edits into `index.sqlite` in milliseconds.
- **Zero-LLM, sub-millisecond retrieval.** No embedding API keys, no background vector daemon, no surprise token bills, and completely deterministic results across machines.
- **Progressive disclosure (`L0` / `L1` → `L2`).** Agents stay fast and frugal by scanning compact summaries first and loading full pages on demand.
- **Strict project isolation.** Project IDs are derived automatically from the Git `origin` remote URL (worktree-safe) or canonical path hash — pages from unrelated repositories never leak into search results.

### Local vault layout (`_global` + `projects/<project-id>`)

Default path: `$XDG_DATA_HOME/agent-manager/memory` or `~/.local/share/agent-manager/memory` (configurable via `--vault` or `config.toml`), keeping your working repositories clean:

```text
~/.local/share/agent-manager/memory/
├── index.sqlite                  # derived WAL + FTS5 + tags + link-graph index (rebuildable)
├── usage.sqlite                  # local MCP/CLI usage telemetry (preserved across index rebuilds)
├── _global/                      # cross-project knowledge
│   ├── _rules/                   # durable personal rules (included in brief)
│   ├── patterns/                 # reusable engineering patterns
│   └── tools/                    # CLI & environment notes
└── projects/
    └── <project-id>/             # auto-derived from git origin URL (worktree-safe) or path hash
        ├── _rules/               # repo invariants (override _global/_rules on conflict)
        ├── decisions/            # architecture decisions (ADRs)
        ├── gotchas/              # subtle bugs and workarounds
        ├── notes/                # domain & architecture notes
        ├── _handoffs/            # inter-agent continuity batons (project-only)
        └── _checkpoints/         # isolated per-session passive hook snapshots (auto-pruned)
```

### Compact 8-tool stdio MCP server (`agent-manager mcp`)

| Tool | Purpose | Token profile |
| --- | --- | --- |
| `memory_brief` | Deterministic session briefing: pending handoff, recent checkpoints (with `session_id` and `turn_count`), project `_rules/`, global `_rules/`, and L0/L1 page index. | Bounded (`max_chars`, default `6000`, clamped `1500..=20000`) |
| `memory_search` | Hybrid RRF search (`FTS5 BM25` + tags/entities + 1-hop `[[links]]`, `k = 60`, `1.5×` project boost) with temporal decay, usage reinforcement, and feedback weighting across `all\|project\|global`. Pass `include_sessions: true` (with optional `session_scope: project\|workspace\|all`) to also search session checkpoints via FTS5. | Compact L0/L1 & session snippets only |
| `memory_read` | Loads the full Markdown body (**L2**) for a single `project:...` or `global:...` reference. | On demand |
| `memory_write` | Atomically creates/updates a curated `.md` page (`scope` defaults to `"project"`, supports `pinned: true` and `expires_at`) and syncs `index.sqlite`. | Write payload only |
| `memory_handoff` | `create`, `accept`, `cancel`, or `list` project handoffs when pausing or switching agents (`claude` ↔ `agy` ↔ `opencode` ↔ `codex`). | Compact, project-scoped |
| `memory_feedback` | Records `helpful`, `stale`, or `wrong` feedback on a page to tune search salience and flag outdated pages during pruning. | Tiny confirmation payload |
| `memory_sessions` | Lists recent agent session checkpoints (`session_id`, `agent`, `project_id`, `cwd`, `branch`, `status`, `updated_at`, `turn_count`, first/last goal, touched files) across `scope: project\|workspace\|all` with optional `agent` filter and `limit` (`1..=50`, default `10`). | Compact structured list |
| `memory_session_read` | Reads detailed multi-turn session history by `session_id` (or `latest: true` for the most recent prior session) with configurable `turns` (default `10`) and `max_chars` (`1000..=30000`, default `12000`), secret redaction, and strictly read-only transcript fallback enrichment (Claude respecting `CLAUDE_CONFIG_DIR`, Antigravity `transcript.jsonl`, OpenCode `opencode.db` `mode=ro`). | Budgeted (`max_chars`, default `12000`) |

### One-command installation (`agent-manager install memory`)

Safely merges `agent-memory` (stdio JSON-RPC 2.0 via `agent-manager memory mcp --agent <name>`), unrestricted MCP tool allowlists, passive lifecycle hooks, and managed routing instructions without clobbering existing agent configs:

```sh
agent-manager install memory                     # install MCP, permissions, hooks & rules for claude, agy, opencode, and codex
agent-manager install memory --agent codex       # install only for OpenAI Codex CLI
agent-manager install memory --agent agy         # install only for Antigravity CLI
agent-manager install memory --dry-run           # preview planned file edits without writing
agent-manager install memory --no-rules          # skip writing CLAUDE.md / AGENTS.md routing rules
agent-manager install memory --no-permissions    # skip adding unrestricted MCP tool allowlist entries
agent-manager install memory --no-hooks          # skip registering passive lifecycle hooks
agent-manager uninstall memory                   # cleanly remove MCP entries, allowlists, hooks & managed rules
```

| Agent | MCP config file (safe JSON merge) | Tool allowlist (`--no-permissions` skips) | Passive hooks (`--no-hooks` skips) | Routing instructions (`--no-rules` skips) |
| --- | --- | --- | --- | --- |
| **Claude Code** | `~/.claude.json` or `$CLAUDE_CONFIG_DIR/.claude.json` (`mcpServers.agent-memory`) | `~/.claude/settings.json` or `$CLAUDE_CONFIG_DIR/settings.json` (`permissions.allow` += `mcp__agent-memory__*`) | `~/.claude/settings.json` or `$CLAUDE_CONFIG_DIR/settings.json` (`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `Stop`, `PreCompact`, `SessionEnd`) | Managed block in `~/.claude/CLAUDE.md` or `$CLAUDE_CONFIG_DIR/CLAUDE.md` |
| **Antigravity (`agy`)** | `~/.gemini/config/mcp_config.json` (`mcpServers.agent-memory`) | `~/.gemini/antigravity-cli/settings.json` (`permissions.allow` += `mcp(agent-memory/*)`) | `~/.gemini/config/plugins/agent-memory/hooks.json` (`SessionStart`, `PreInvocation`, `PostToolUse`, `Stop`) | `~/.gemini/config/plugins/agent-memory/{plugin.json,rules/AGENTS.md}` |
| **OpenCode** | `$XDG_CONFIG_HOME/opencode/opencode.json` (or `~/.config/opencode/opencode.json`, `mcp.agent-memory`) | `opencode.json` (`permission["agent-memory_*"] = "allow"`) | — (reads checkpoints via `memory_brief`) | Managed block in `AGENTS.md` alongside `opencode.json` |
| **Codex CLI (`codex`)** | `~/.codex/config.toml` (`[mcp_servers.agent-memory]`) | — (governed by `config.toml` approval policy) | `~/.codex/hooks.json` (`SessionStart`, `Stop`) | Managed block in `~/.codex/AGENTS.md` |

When registered globally, `agent-manager memory mcp` resolves the active project dynamically from the process working directory, MCP `initialize` roots, or the optional `project_dir` tool argument. `agent-manager launch` detects global installation automatically and skips duplicate MCP injection.

### Local Memory & Effective-Usage Web UI (`agent-manager memory web`)

Launch a read-only, loopback-only (`127.0.0.1`) offline dashboard with zero external dependencies or CDN calls to inspect your vault and verify whether agents actually read what you curate:

```sh
agent-manager memory web --open              # binds to http://127.0.0.1:7878 and opens your browser
agent-manager memory web --port 9000 --days 14
```

**Dashboard — Effective Usage Telemetry, Vault Health & Knowledge Gaps**

![Memory Web UI Dashboard showing effective coverage, daily activity, agent breakdown, vault health, top memories, and knowledge gaps](assets/memory-web-dashboard.png)

- **Effective Usage KPIs (`usage.sqlite`):** Tracks `brief`, `search`, `read`, `write`, `delete`, and `handoff` calls per project and agent (`claude`, `agy`, `opencode`, `codex`, `cli`), computing effective coverage (% of active pages actually read), search hit rate, **search → read funnel conversion**, daily activity trends, and cross-platform session adoption.
- **Vault Health & Knowledge Gaps:** Surfaces zero-hit queries agents searched for, never-read/cold pages, expired pages, orphan pages (0 links), and broken `[[links]]`.

**Interactive Knowledge Graph & Live RRF Explorer**

![Memory Web UI Knowledge Graph displaying interconnected project and global curated memory nodes](assets/memory-web-graph.png)

- **Interactive SVG Link Graph:** Explore how project (`●`) and global (`◆`) rules, decisions, gotchas, notes, patterns, and tools connect via `[[links]]`, click any node to inspect backlinks and read telemetry, or switch to the **Memories** explorer to run read-only live hybrid RRF queries and preview compiled session briefings.

### Memory CLI commands (`agent-manager memory`)

```sh
agent-manager memory path
agent-manager memory web [--port 7878] [--open] [--days 30]
agent-manager memory brief [--max-chars 6000]
agent-manager memory search [--scope all|project|global] [--limit 10] <query...>
agent-manager memory read project:decisions/mcp-stdio.md
agent-manager memory write --kind decision --slug mcp-stdio --title "Use stdio MCP" --summary "No daemon needed" --body "..." [--pinned]
agent-manager memory list [--scope all|project|global]
agent-manager memory delete project:notes/old-note.md
agent-manager memory reindex [--all]
agent-manager memory feedback project:decisions/mcp-stdio.md helpful --note "Saved debugging time"
agent-manager memory prune [--scope all|project|global] [--checkpoint-days 30] [--dry-run]
agent-manager memory handoff create --title "Finish retry policy" --summary "Core wired, tests left" --next "Add backoff test"
agent-manager memory handoff list
agent-manager memory handoff accept [ID]
```

---

## Tmux Orchestration & Live Status Bar

### Workspace split (`agent-manager launch`)

Run Claude Code, Antigravity CLI (`agy`), OpenCode, or Codex CLI (`codex`) inside tmux with a compact footer split running `agent-manager` attached specifically to that launched session. The launcher preserves your active shell environment and profile (`ACTIVE_PROFILE`, `GIT_SSH_COMMAND`, `AWS_*`, `KUBECONFIG`, `GH_TOKEN`, etc.) inside the new pane/session — overriding or unsetting stale variables inherited from an already-running tmux server without mutating other sessions:

![Tmux workspace launched with agent-manager showing active agent pane, bottom boxes-only monitor HUD, and live tmux status bar](assets/tmux-workspace.png)

```sh
agent-manager launch claude                      # tmux split with live monitor footer
agent-manager launch --memory claude             # ephemeral memory MCP + routing prompt for this session only
agent-manager launch --memory agy --model gemini-4-neon-high
agent-manager launch --memory opencode           # injects OPENCODE_CONFIG_CONTENT for this session only
agent-manager launch --memory codex              # injects ephemeral -c mcp_servers.agent-memory.* overrides for this session only
agent-manager launch --no-memory claude          # explicitly disable even if enabled_by_default = true in config.toml
agent-manager launch --dry-run --memory agy      # preview planned tmux commands and memory wiring without side effects
agent-manager launch -w claude                   # inside tmux: open a new window instead of splitting in place
```

### Live `tmux-status` bar widget

Embed a single-line, strictly read-only status widget directly into your tmux status bar to monitor agent delegation depth, accumulated tokens, live memory reads/writes, vault inventory, and pending handoffs at a glance — even when the footer split is collapsed:

![Annotated anatomy of the live tmux status bar widget showing agent flow tree, session tokens, memory status, live session reads and writes, vault count, and pending handoffs](assets/tmux-status-bar.png)

Add to `~/.tmux.conf` to enable the floating popup, status bar widget, and status bar toggle across **every** tmux session (even without `agent-manager launch`):

```tmux
bind-key A run-shell -b 'agent-manager tmux-popup -c "#{client_name}" "#{pane_id}"'
bind-key t run-shell -b 'agent-manager tmux-term -c "#{client_name}" "#{pane_id}"'
bind-key b if-shell -F '#{==:#{status},off}' 'set-option status on' 'set-option status off'
set -g status-interval 2
set -ag status-right ' #(agent-manager tmux-status --pane "#{pane_id}" --project "#{pane_current_path}") '
```

Pass `--no-session` or `--no-memory` to hide either segment, `--color state|model|none` to choose dot coloring, or `--vault DIR` to point at a custom vault.

### Automatic tmux shortcuts registered by `launch`

All shortcuts use your tmux **prefix** (`Ctrl+b` by default) and are only bound when unbound or already pointing to `agent-manager`, never clobbering existing bindings:

| Shortcut (default prefix = `Ctrl+b`) | Action | Customize / Disable |
| --- | --- | --- |
| `prefix + a` (`Ctrl+b` then `a`) | Toggle the bottom footer monitor split on/off | `--toggle-key KEY` / `--no-toggle-key` |
| `prefix + A` (`Ctrl+b` then `Shift+a`) | Open the **floating agent-flow popup** (`--boxes-only`; press `b` inside for logs, `q` or `Esc` to close) | `--popup-key KEY` / `--no-popup-key` |
| `prefix + t` (`Ctrl+b` then `t`) | Toggle a **persistent floating shell terminal popup** inheriting the active pane/session profile (`Esc Esc` double-tap, `prefix + t`, or `prefix + d` hides only the popup while long-running commands like `terraform apply` keep running; single `Esc` forwards immediately to `vim` and TUI apps; `exit` or `Ctrl+d` closes the shell) | `--term-key KEY` / `--no-term-key` |
| `prefix + b` (`Ctrl+b` then `b`) | Toggle the **tmux status bar** on/off for the current session | `--status-key KEY` / `--no-status-key` |
| `Ctrl+Click` (or `o` in `copy-mode-vi`) | Open a clicked/selected `.md` / `.markdown` link or path in a floating **`glow -p` popup** (`Esc` or `q` to close; requires `glow`, e.g. `brew install glow`; non-Markdown clicks are ignored) | Override via `tmux.conf` template |

### Customizable tmux config template (`tmux.conf`)

`agent-manager launch` renders its tmux session configuration from the built-in template [`crates/cli/assets/tmux.conf.tmpl`](crates/cli/assets/tmux.conf.tmpl) (which enables OSC 8 hyperlinks, session mouse mode, `Ctrl+Click` / `copy-mode-vi o` Markdown popups via `agent-manager tmux-open`, `prefix + t` persistent floating shell terminal popup via `agent-manager tmux-term`, dynamic terminal/Ghostty window titles formatted as `PROFILE:Session Title` via `set-titles-string`, and the dedicated/embedded status bar).

To customize tmux options, popup dimensions, or bindings without recompiling, copy [`crates/cli/assets/tmux.conf.tmpl`](crates/cli/assets/tmux.conf.tmpl) to `$XDG_CONFIG_HOME/agent-manager/tmux.conf` (defaults to `~/.config/agent-manager/tmux.conf`). All `{{placeholder}}` tokens (`{{session_id}}`, `{{monitor_bin}}`, `{{status_left}}`, `{{status_right}}`, `{{set_titles_string}}`, `{{md_popup_width}}`, `{{md_popup_height}}`, `{{term_key}}`, `{{term_popup_width}}`, `{{term_popup_height}}`, etc.) and `# @if <flag>` / `# @endif` guards are expanded automatically before `tmux source-file`.

---

## Read-Only Live Monitor

Attach `agent-manager` directly in any terminal (`agent-manager --auto`), toggle full view with `b` inside the footer split or popup, or run text-only summaries with `--headless`. The TUI renders real-time multi-agent hierarchies with animated pixel-art mascots (Antigravity Swarm Bees & Monsters, Claude Code Octopuses), live tool/memory event logs, and `0.08%` idle CPU overhead:

![Full TUI monitor view showing multi-agent hierarchy with pixel-art mascots, live MCP memory and tool event log, CPU meter, and keyboard shortcuts](assets/monitor-full-view.png)

### Behavior & keyboard shortcuts

- `--auto` resolves symlinks, walks up to the repository root (stopping at `.git` and strictly below `$HOME`), and prioritizes actively running sessions over idle ones.
- `--source auto` (default) compares the latest Claude Code, Antigravity CLI, OpenCode, and Codex CLI sessions for the target project.
- `--follow` hot-swaps cleanly across session resets (`/clear` in Claude Code, `/new` in Antigravity CLI, OpenCode, or Codex CLI). Enabled by default under `launch` (disable with `--no-follow`).
- `--stats` prints average CPU usage (`getrusage` over wall time) on exit.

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

## CLI Reference

```sh
agent-manager                            # open the TUI monitor for the current directory's latest session
agent-manager monitor --auto             # explicit subcommand alias for the TUI monitor
agent-manager install memory             # register stdio agent-memory MCP + hooks + rules
agent-manager uninstall memory           # cleanly remove stdio agent-memory MCP + hooks + managed rules
agent-manager launch claude              # launch in tmux with live monitor footer attached
agent-manager memory brief               # print the project's deterministic session briefing
agent-manager memory search "sqlite wal" # hybrid FTS5 + tags + link-graph RRF search
agent-manager memory web --open          # open the read-only loopback memory & effective-usage web UI
agent-manager mcp --project .            # run the 8-tool stdio MCP server directly
agent-manager --headless --duration 10   # text-only monitor summary without a TUI
```

```text
usage: agent-manager [monitor] [--auto] [--source auto|claude|antigravity|opencode|codex] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]
       agent-manager install memory [--agent all|claude|agy|antigravity|opencode|codex] [--vault DIR] [--bin PATH] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]
       agent-manager uninstall memory [--agent all|claude|agy|antigravity|opencode|codex] [--no-rules] [--no-permissions] [--no-hooks] [--dry-run]
       agent-manager launch [OPTIONS] <claude|agy|antigravity|opencode|codex> [--] [AGENT_ARGS...]
       agent-manager mcp [--project DIR] [--vault DIR] [--require-env VAR] [--agent NAME]
       agent-manager memory <mcp|brief|search|read|write|delete|list|reindex|path|web|handoff|hook> [OPTIONS]
       agent-manager tmux-toggle [PANE_ID]
       agent-manager tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]
       agent-manager tmux-term [-W|--width W] [-H|--height H] [-c|--client CLIENT] [--cwd DIR] [PANE_ID]
       agent-manager tmux-open [--hyperlink URL] [--word TEXT] [--cwd DIR] [-W|--width W] [-H|--height H] [-c|--client CLIENT]
       agent-manager tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode|codex] [--root DIR] [--vault DIR] [--color state|model|none] [--max-dots N] [--no-session] [--no-memory]
       agent-manager --headless [--auto] [--source auto|claude|antigravity|opencode|codex] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]
       agent-manager --help | --version
```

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

## Tools & Tech Stack

`agent-manager` intentionally keeps its dependency surface tiny, auditable, and 100% local:

| Layer | Tools & Technologies | Why |
| --- | --- | --- |
| **Language & Runtime** | **Rust 1.85+ (Edition 2024)** | Single static-feel native binary, fast startup for hooks/status bar, `0.08%` idle CPU. |
| **TUI & Terminal Graphics** | **Ratatui 0.30** · **Crossterm 0.29** · **Kitty / iTerm2 Graphics** (+ Unicode half-block fallback) | Flicker-free terminal rendering with HD pixel-art mascots and mouse-resizable panes. |
| **Memory Search & Telemetry** | **Markdown + YAML frontmatter** · **System `libsqlite3` via direct `libc` FFI** (WAL + **FTS5 BM25** + **RRF `k = 60`**) | Human-readable vault with sub-millisecond hybrid search and zero external database crates. |
| **Agent Integration** | **MCP over stdio (JSON-RPC 2.0)** · **Passive CLI Hooks** (`SessionStart`, `UserPromptSubmit`/`PreInvocation`, `PostToolUse`, `Stop`, `PreCompact`, `SessionEnd`) | Works natively across Claude Code, Antigravity CLI (`agy`), OpenCode, and Codex CLI with zero background daemon. |
| **Loopback Web UI** | **Stdlib `std::net::TcpListener` HTTP/1.1** · **Embedded offline SPA** (vanilla HTML/CSS/SVG/JS) | Zero HTTP/web crates, zero external CDNs, strictly read-only (`GET`/`HEAD`) on `127.0.0.1`. |
| **Terminal Multiplexer** | **`tmux`** (`launch`, `tmux-toggle`, `tmux-popup`, `tmux-open`, `tmux-status`) | Clean profile-preserving splits, floating overlays, `glow` Markdown link popups, customizable tmux template, and 1-line status bar telemetry. |
| **Serialization & Config** | **Serde** · **`serde_json`** · **`toml`** · **`chrono`** | Safe JSON config merging for agent settings, strict TOML themes, and ISO-8601 timestamps. |
| **Quality & Security Gates** | **Clippy (`-D warnings` + `clippy.toml`)** · **Proptest** · **Static source audits** · **`sandbox-exec`** | Enforces pure domain crate boundaries, read-only transcript safety, and zero outbound network access. |

---

## Architecture & Non-Negotiable Invariants

### Rules that do not bend

- **Strictly read-only over agent transcripts and runtime data.** The monitor and launcher never create, modify, or delete anything under `~/.claude`, `~/.gemini/antigravity-cli`, `~/.local/share/opencode`, or `~/.codex` (and never open Antigravity's or Codex's SQLite WAL databases). Enforced by static source audits and runtime non-interference tests. User-level agent config files are edited exclusively when explicitly invoked via `agent-manager install memory` / `uninstall memory`.
- **Zero outbound network access.** `monitor-domain`, `monitor`, `memory`, and `cli` have zero network crates and no `std::net` (verified statically and at runtime under `sandbox-exec (deny network*)`). The optional `memory-web` dashboard lives in its own isolated crate binding strictly to loopback `127.0.0.1` using only `std::net::TcpListener` with zero external HTTP/network crates.
- **No invented progress / missing fields stay unknown.** Shape and text always carry state (`◉`, `●`, `○`, `✕`, `?`); color reinforces state but is never its sole carrier.
- **Accurate token accounting.** Deduplicates repeated `message.id` usage entries instead of double-counting streaming lines.

### Workspace crate layout

Five modular crates enforcing strict dependency direction at compile and lint time:

| Crate | Responsibility | Invariants |
| --- | --- | --- |
| `crates/monitor-domain/` | Monitor events, fold, tree, session, log, state. | **Pure**: no I/O, no clock, no terminal (`clippy.toml` + `dependency_direction` test). |
| `crates/monitor/` | Strictly read-only transcript observer, discovery, session memory-adoption scanner, headless summary, config, and TUI. | **Read-only** static audit over `crates/monitor/src`. |
| `crates/memory/` | Curated Markdown vault (`_global` + `projects/<id>`), SQLite WAL/FTS5/graph + session index, persistent usage telemetry (`usage.sqlite`), analytics, deterministic briefing, handoffs, multi-turn passive hooks, agent config installer/uninstaller, and 8-tool stdio MCP server. | Zero network, zero external LLM calls; writes strictly inside vault except when explicitly running `install`/`uninstall`. |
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
