# agent-monitor (Rust)

A terminal panel that watches a **Claude Code** or **Antigravity CLI (`agy`)** session live —
the main session, the tree of running agents, an event log, and a status bar. **Read-only**: it
reads the transcripts under `~/.claude/projects/` and `~/.gemini/antigravity-cli/brain/` and
never writes anything there (nor opens Antigravity's SQLite WAL databases).

## Build and run

```sh
cargo build --release
./target/release/agent-monitor           # watches the most recent session of the current project
```

To install it for daily use (lands in `~/.cargo/bin/agent-monitor`, and `--force` updates it):

```sh
cargo install --path app --locked
agent-monitor                            # from any project directory
agent-monitor --auto                     # auto-detect active source/session and attach immediately
```

```
usage: agent-monitor [--auto] [--source auto|claude|antigravity|opencode] [--file PATH | --session ID | --project DIR] [--root DIR] [--logs | --boxes-only] [--wait | --wait-new] [--follow] [--stats] [TARGET]
       agent-monitor launch [OPTIONS] <claude|agy|antigravity|opencode> [--] [AGENT_ARGS...]
       agent-monitor tmux-toggle [PANE_ID]
       agent-monitor tmux-popup [-W|--width W] [-H|--height H] [-c|--client CLIENT] [PANE_ID]
       agent-monitor tmux-status [--pane PANE_ID] [--project DIR] [--source auto|claude|antigravity|opencode] [--root DIR] [--color state|model|none] [--max-dots N]
       agent-monitor --headless [--auto] [--source auto|claude|antigravity|opencode] [--duration S] [--interval MS] [--no-recompute] [--quiet] [TARGET]
       agent-monitor --help | --version
```

### Launching an agent inside tmux (`agent-monitor launch`)

Run Claude Code, Antigravity CLI (`agy`), or OpenCode inside tmux with a compact footer split
running `agent-monitor` attached specifically to that launched session:

```sh
agent-monitor launch claude                      # opens tmux with claude on top + live footer below
agent-monitor launch agy --model gemini-4-neon-high
agent-monitor launch opencode                    # works with opencode too
agent-monitor launch --height 12 claude -- --resume <session-id>
agent-monitor launch -w claude                   # inside tmux: open a new window instead of splitting in place
agent-monitor launch --toggle-key M-m claude     # customize the tmux prefix keybinding to toggle the footer
```

- **Outside tmux**: creates a dedicated tmux session sized to your terminal, hides its tmux status bar (`status off`, session-scoped — pass `--tmux-status` to keep it visible), and attaches to it.
- **Inside tmux**: splits the current pane in place by default (staying in the current window without modifying your session's tmux status bar); pass `-w` / `--new-window` to open a new tmux window instead (`--in-place` / `--here` remains accepted as an explicit alias).
- **Layout & sizing**: starts in barless log view (`--logs`) with dynamic height auto-fitting (`--tmux-auto-resize`); pass `--boxes-only` for compact boxes-only view, or `-H N` / `--height N` / `--no-auto-resize` for a fixed footer height.
- **Runtime footer toggle (`prefix + a`)**: `launch` binds `prefix + a` (customizable via `--toggle-key KEY`, or disabled via `--no-toggle-key`; the default key is only bound when unbound or already pointing to `agent-monitor tmux-toggle`, never clobbering an existing user binding) to `agent-monitor tmux-toggle "#{pane_id}"`. Press `prefix + a` from either the agent pane or the footer pane to hide/restore the footer split cleanly — and on any ordinary tmux pane it toggles an ad-hoc footer watching that pane's working directory.
- **Floating agent-flow popup (`prefix + A`)**: `launch` also binds `prefix + A` (customizable via `--popup-key KEY`, or disabled via `--no-popup-key`; same non-clobbering guard) to `agent-monitor tmux-popup -c "#{client_name}" "#{pane_id}"`. Opens a floating borderless tmux popup (`85%` × `55%` by default, configurable via `-W`/`-H`) in **`--boxes-only`** mode showing only the live agent flow — press `b` inside the popup at any time to reveal the event log, or `q`/`Esc` to dismiss without reflowing the agent pane.
- **Tmux status bar widget (`agent-monitor tmux-status`, Fluxo B)**: prints a compact, read-only one-line agent flow for `status-right` (e.g. `agy ◉┈●●○`, `claude ◉┈●✕○`, `agy ○┈○○○`) — `◉` root busy, `●` sub-agent running, `○` idle/done, `✕` interrupted, `?` unknown, `┈` depth connector, printing nothing when no session exists for the pane's project. Supports `--color state|model|none` and `--max-dots N` (default 8, prioritizing running/interrupted agents before `+N` overflow).

To enable the floating popup and status bar widget on every tmux pane (even without `agent-monitor launch`), add to `~/.tmux.conf`:

```tmux
bind-key A run-shell -b 'agent-monitor tmux-popup -c "#{client_name}" "#{pane_id}"'
set -g status-interval 2
set -ag status-right ' #(agent-monitor tmux-status --pane "#{pane_id}" --project "#{pane_current_path}") '
```
- **Session binding & auto-follow**: assigns a fresh `--session-id` UUID for new `claude` sessions, extracts explicit resume/session IDs when provided, and uses pre-launch snapshot + `--wait-new` correlation for fresh `agy` / `opencode` sessions (100% read-only, no temp files). Enables `--follow` by default so running `/clear` or starting a new conversation in the launched agent seamlessly reattaches the footer; pass `--no-follow` to stay pinned to the initial session.
- **Clean lifecycle**: closing the agent auto-closes the footer split cleanly via `--watch-pid` without reacting to unrelated panes or windows closing; closing the footer (`q` or `prefix + a`) leaves the running agent intact. Run `agent-monitor launch --help` for all options.

`--auto` detects the active source (**Claude Code** or **Antigravity CLI**) and best matching
session for the current directory (or `--project`) and attaches immediately. It resolves symlinks,
walks up to the nearest matching ancestor within the repository (stopping at `.git` and strictly
below `$HOME`), and prioritizes actively running sessions (open turn or running sub-agents) over
more recently modified idle sessions. `--auto` works with `--source`, `--project`, `--root`,
`--headless`, and `--stats`, and cannot be combined with explicit targets (`--file`, `--session`,
or a positional `TARGET`).

`--source auto` (the default) compares the most recent Claude Code and Antigravity CLI sessions
for the target project and watches whichever was updated most recently. Pass `--source claude`
or `--source antigravity` to restrict discovery to one platform. `--file PATH` auto-detects the
transcript format.

`--follow` keeps the panel attached across session resets (`/clear` in Claude Code, `/new` in
Antigravity CLI or OpenCode): when the current session is idle and a brand-new unseen session for
the same project and platform appears on disk, the panel hot-swaps to it in place while preserving
view settings and ignoring pre-existing sibling sessions. It is enabled by default under
`agent-monitor launch` (disable with `--no-follow`), and can be toggled live from the `/` console.

`--stats` prints, on exit and after the terminal is restored, the average CPU of the panel
itself. `--headless` prints the observed state as text, without a TUI — useful for checking
what the panel reads without looking at it.

By default, `agent-monitor` opens in **boxes-only** mode with the session name embedded on the
top-left of the outer border (reading `/rename` titles read-only from Claude Code `custom-title`
or Antigravity `annotations/<id>.pbtxt`, falling back to swarm title, session id, or project
directory), the provider pixel-art mascot in the top-left inner corner below `╭` (Chibi blue
horned creature for Antigravity/Gemini, Chibi Octopus for Claude, with an animated 2 Hz `z..`
indicator beside it when the entire session is idle), and the boxes vertically centered. Press `b` at any time to
restore the full view (title bar, legend, event log, and status bar), or `l` to hide/show the
session name on the top border. Defaults can be overridden under `[view]` in `config.toml`.

| Key | What it does |
| --- | --- |
| `q`, `Esc`, `Ctrl+C` | quit |
| `p` | pause or resume log scrolling |
| `b` | toggle boxes-only view (default on; hide bars, center vertically) |
| `l` | toggle session name on the top border in boxes-only view (default on) |
| `a`, `s`, `d` | align boxes left, center, or right |
| `?` | show or hide the help |
| `[` `]` | move the graph/log divider by 1 line |
| `{` `}` | move the divider by 5 lines |
| `/` | open the command console |

The divider also takes the mouse: press on the dotted rule and drag.

The console commands the panel, never the observed session: nothing is sent to it and nothing
under `~/.claude` is written. It supports two commands: `color` and `follow`. `color pink` paints
the outline and the log ruler; `color default` goes back to the theme; `color auto` undoes the
choice, and the outline follows the color the session itself picked with `/color`. `follow`
toggles auto-reattach live (`follow on` / `follow off` set it explicitly). A refused argument
keeps the console open and changes nothing. `Esc` closes it, `Ctrl+C` still quits, and the color
in effect is named in the status bar, because color is never the only carrier.

## What it costs

Measured as process CPU over wall time, as a percentage of one core, via
`getrusage(RUSAGE_SELF)` — not sampled from the outside.

| Situation | CPU | Draws / 12 s |
| --- | --- | --- |
| Idle session, no live agent | 0.08% | 2 |
| Idle session, agents working | 0.20% | 48 |
| Busy session | 0.20% | 48 |

Idle costs almost nothing because the panel does not redraw when nothing changed and
nothing is animating. The middle row is the point: when agents are working the session
itself may be idle, and the screen still has to move.

## Layout

Two crates, and the split is the main architectural decision:

| Crate | What it holds | Dependencies |
| --- | --- | --- |
| `domain/` | Events, fold, tree, session, log, state. **Pure**: no I/O, no clock, no terminal. | `chrono` |
| `app/` | Everything that touches the world: reading, polling, discovery, CPU, CLI, TUI. | `serde_json`, `toml`, `libc`, `ratatui`, `crossterm`, … |

Purity is not an honour system: `domain/clippy.toml` forbids `std::fs`, `SystemTime::now`
and `Instant::now` inside the crate, and the lint fails the build. Time and files enter
`domain` as injected values, which is also what makes the whole fold testable without a
disk.

One name deserves explaining: the crate is `domain` and not `core` because a local crate
named `core` shadows the standard one and breaks `core::mem::swap` with E0433. We found
that the expensive way.

## Rules that do not bend

They come from the specs:

- **Read-only.** Never create, change, or delete anything under `~/.claude` or
  `~/.gemini/antigravity-cli` (including never opening SQLite WAL databases). There is a
  test that runs over static copies of every fixture and compares tree, sizes and mtimes.
- **No invented progress.** Claude Code does not report how much of a task is done; any
  percentage on screen would be a lie.
- **A missing field reads as unknown**, never as a default dressed up as real.
- **Colour is never the only carrier.** Everything colour says also exists as text, with a
  single documented exception at the last degradation step.
- **Privacy.** Prompts and tool results enter the log as a one-line summary, with the
  omitted size shown; the full body never reaches the screen.
- **Derive from mutable sources, accumulate only over append-only *and distinct* ones.**
  Token usage repeats across lines sharing a `message.id`; summing it inflated the count by
  2.5×.

## Configuration & Theme

With no configuration the panel inherits the terminal's foreground and background, with one
exception: the title and status bars get their own background, an ANSI named colour, so they
stay readable on light and dark terminals alike. To override theme, frame rate, or initial view
settings, write `<config dir>/agent-monitor/config.toml` (`$XDG_CONFIG_HOME` when set, else `~/.config`):

```toml
[view]
boxes_only = true      # false to start with title bar, legend, log, and status bar
align = "left"         # "left" | "center" | "right"
border_info = true     # false to hide the session name on the top border
```

## Where to look

| Path | What it is |
| --- | --- |
| `openspec/specs/` | **The contract**, in Portuguese. Behaviour, not implementation. Each scenario is a test. |
| `openspec/changes/` | Proposals, designs and task lists, in Portuguese. |
| `docs/PLATAFORMA.md` | What Claude Code writes to disk, measured — and the pitfalls of the format. |
| `docs/PLATAFORMA_ANTIGRAVITY.md` | What Antigravity CLI (`agy`) writes to disk, measured — and the pitfalls of the format. |
| `docs/ACHADOS.md` | The 19 defects of the Python implementation, with the test that catches each. |
| `docs/DESEMPENHO.md` | Where the Python version's CPU goes, and the target for this one. |
| `tests/fixtures/` | Real, anonymised transcripts: 3-level hierarchy, stopped agent, agent without metadata, invalid JSON, truncated line, unknown type. |
| `referencia/` | The original implementation's archived changes, kept as a record of decisions. |

The specs and the planning documents are deliberately in Portuguese; the code, the interface
and these docs are in English.

## Tests

```sh
cargo test --workspace     # 343 tests
./scripts/lint.sh          # clippy for domain and for the workspace
cargo fmt --all --check
```

Two habits are worth keeping if you touch this: a test that does not fail against the old
code proves nothing, so sabotage it once and watch it go red; and an invariant between two
constants belongs in `const _: () = assert!(…)`, not in a test, where the compiler folds it
away and the assertion silently passes forever.
