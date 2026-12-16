## Why

A Claude Code session that delegates work to sub-agents turns into a black box: the terminal shows a column of text, and anyone following along cannot tell at a glance how many agents are alive, which model each one is using, which ones have already finished, and what just happened. The data exists — Claude Code writes the session transcript and one transcript per sub-agent under `~/.claude/projects/` —, but nothing reads them.

`opencow` is a TUI that reads those files live and renders the session as a dashboard: the main session node, sub-agent lanes with status, an event log, and a status bar. It only observes; it executes nothing, writes nothing, and does not replace `claude`.

## What Changes

- New Python project (`opencow`), TUI built with [Textual], runnable as `opencow` in a terminal alongside `claude`.
- **Session discovery**: with no arguments, resolves the project directory from `cwd` (Claude Code's rule: non-alphanumeric characters → `-`) and picks the most recent session; `--session <id>`, `--project <path>`, and `--file <path.jsonl>` pin the target.
- **Live reading**: incremental tailing of the session transcript and `…/<session-id>/subagents/agent-*.jsonl`, along with their corresponding `agent-*.meta.json` files; partial lines and unknown types are tolerated.
- **Anti-corruption layer**: Claude Code's JSONL is an internal format with no stability contract. A single module translates raw lines into our own event vocabulary; the rest of the app never sees raw JSON.
- **The view**, mirroring the approved mockup: title bar, model color legend, main session node (model, effort level, advisor), sub-agent lane (one card per agent, with type, model, activity meter, and status), timestamped event log panel, and footer with the session command line plus status bar.
- **Role colors**, derived from each node's model: opus → purple, sonnet → orange, haiku → blue.
- **Read-only by contract**: opens files in read-only mode, never writes under `~/.claude`, makes no network requests, sends no prompts.

### Explicitly Out of Scope

- Typing a prompt and sending it to the observed session. The choice was "read-only observer": the footer shows the session command line as text, not as input.
- Attaching to an interactive session via API — none exists. The source is the on-disk transcript. (`claude agents --json` only sees background sessions; left for a future change.)
- The "fork layer" panels and percentage progress bars from the mockup. Claude Code does not emit sub-agent progress or anything equivalent to "forks"; inventing that number would be lying on screen. In its place goes an **activity meter** (tool calls and elapsed time), labeled as activity.
- History browsing, search, replay, cross-session aggregate metrics, export.

## Capabilities

### New Capabilities

- `session-source`: target session discovery, incremental reading of transcripts (main and sub-agents), translation of raw lines into stable events, and maintenance of derived session state.
- `observer-tui`: the terminal application — layout, panels, colors, log, status bar, keybindings, small-terminal behavior, and user-visible error handling.

### Modified Capabilities

None — new project, no existing specs.

## Impact

- **Repository**: currently only contains `openspec/`. Gains a Python package (`src/opencow/`), `pyproject.toml` managed by `uv`, tests with transcript fixtures, and a `README.md`.
- **Dependencies**: `textual` (TUI) and `rich` (bundled). Nothing else at runtime; parsing uses only the stdlib.
- **External coupling**: Claude Code's JSONL format is internal and changes across versions (verified on v2.1.329). The risk is confined to the translation module and covered by fixtures; when the format changes, the TUI degrades to "unknown event" instead of crashing.
- **Privacy**: prompt contents and tool results appear on screen. The log shows truncated summaries by default, never the full body of a result.
