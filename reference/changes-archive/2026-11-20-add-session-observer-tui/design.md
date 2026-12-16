## Context

Motivation and scope: see `proposal.md`. Requirements: see `specs/session-source/spec.md` and `specs/observer-tui/spec.md`.

What was established about the platform, verified on Claude Code 2.1.329 and transcripts on this machine:

- **There is no public API to attach to an interactive session** of `claude` open in a terminal. The documented surfaces (`claude agents --json`, `claude logs`, `claude attach`) only see background sessions. That leaves the on-disk transcript — which is exactly the source we need for an observer.
- **Session transcript**: `~/.claude/projects/<cwd-with-non-alphanumerics-replaced-by-hyphen>/<session-id>.jsonl`, one JSON line per event, written throughout the session.
- **Sub-agents**: `~/.claude/projects/<proj>/<session-id>/subagents/agent-<agentId>.jsonl` plus a sibling `agent-<agentId>.meta.json`. The meta file provides, confirmed in a real file: `agentType`, `description`, `model`, `spawnDepth`, `toolUseId`, `requestShape`, `finished`.
- **Useful fields on `assistant` lines of the main transcript**, confirmed: `requestedModel`, `effort`, `perTurnEffort`, `advisorModel`, `attributionSkill`, `thinkingDurationMs`, and `message.usage` with `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`. `user` lines with `toolUseResult` carry the tool result and `permissionDecision`.
- **The format is internal.** The documentation explicitly states that it changes between versions and is not a contract. There are undocumented line types in use today (`api-request`, `api-request-blob`, `attachment`, `queue-operation`, `ai-title`, `file-history-snapshot`, `mode`, `permission-mode`).
- **The mockup has elements without a data source**: the "jev · fork layer", the "forks" counts, and the per-sub-agent percentage progress bars. Claude Code emits nothing equivalent. The advisor panel, by contrast, has a real source (`advisorModel`), even if without the "advice" detail shown in the mockup.

## Goals / Non-Goals

**Goals:**

- A single, narrow boundary with the Claude Code format, so that a version break is contained in one module and covered by fixtures.
- End-to-end asynchronous data path: file reading never blocks screen rendering.
- Layout faithful to the mockup where real data backs it, and honest where it does not.
- Testable without a terminal: derived state is computable from a fixture transcript, without launching the TUI.

**Non-Goals:**

- Abstracting sources other than the on-disk transcript (for example `claude agents --json`, HTTP hooks, OpenTelemetry). The internal source interface is designed to admit a second implementation later, but there is only one in this change.
- Supporting older versions of Claude Code. In this change the target is the installed version; versions whose format diverges fall back to unknown-line degradation.
- Reproducing the full content of a turn (assistant text, diffs, full outputs). The log is one line per event.

## Decisions

### D1 — Data source: transcript tailing, not SDK or hooks

On-disk transcript, read incrementally.

*Why*: it is the only source that sees an interactive session the user opened in their own terminal, which is the chosen use case (side-by-side read-only observer).

*Alternatives*: the **Agent SDK** (`claude-agent-sdk`) would provide typed, stable events, but requires the observer to host the session — which is the "full client" role, ruled out. **Hooks** (`type: "http"` with `async: true`) would give a well-defined push event stream, including `SubagentStart`/`SubagentStop`, but require modifying the user's `settings.json`, only apply to sessions started afterward, and `--bare` disables them — too early to impose that. **`claude agents --json`** only sees background sessions. Hooks remain recorded as the natural evolution for event precision.

### D2 — Explicit anti-corruption layer with its own vocabulary

A `transcript/` module translates raw lines into domain events (`SessionStarted`, `UserPrompt`, `AssistantTurn`, `ToolCallStarted`, `ToolCallFinished`, `SubagentStarted`, `SubagentFinished`, `TurnFinished`, `UnknownLine`). No other module imports Claude Code JSON keys.

*Why*: the format is explicitly unstable. With a narrow boundary, a breaking change becomes "unknown lines increasing" in the status bar and a single red test in one place, rather than exceptions scattered across the UI.

*Alternative*: passing raw dictionaries all the way to the widgets. Faster to write, and leaves the entire UI coupled to a format that changes without notice.

### D3 — Three-layer pipeline, with state in the middle

```
discovery → tailer → parser → SessionState → widgets
            (async)  (pure)   (pure)         (Textual)
```

`tailer` is the only part that touches the filesystem; `parser` and `SessionState` are pure functions over lines and events; widgets only read state. The app observes Textual's reactive state and redraws.

*Why*: makes all specified behavior testable without a TTY — feed a fixture and assert on state. It also ensures file reading never blocks the TUI event loop.

### D4 — 200 ms polling with `os.stat`, not filesystem notifications

One async task per watched file, waking up every 200 ms: compares `st_size`/`st_ino`, reads the delta from the saved offset, keeps a partial-tail buffer, and only emits lines terminated by `\n`.

*Why*: comfortably meets the one-second limit in the spec, is trivially predictable, and avoids a native dependency. `watchfiles`/`inotify` add a dependency and, on macOS with `FSEvents`, offer no better guarantee for append-only files. A different inode or a size smaller than the offset ⇒ rotation/truncation ⇒ restart from zero and rebuild state (spec requirement).

### D5 — Sub-agent discovery via directory scan

The same 200 ms loop scans `…/<session-id>/subagents/` for new `agent-*.jsonl` files and rereads `*.meta.json` while `finished` is false. Each sub-agent transcript gets its own tailer.

*Why*: `meta.json` delivers type, description, model, depth, and completion for free — the exact fields of the card in the mockup. The sub-agent transcript provides activity volume. The case "transcript exists, meta does not yet" is real and specified.

### D6 — Activity meter instead of a progress bar

Each sub-agent card shows a bar whose origin is declared: number of observed tool calls and elapsed time, normalized against the highest value among live agents, labeled "activity". A running agent gets animation; a finished agent gets a full bar and a completed marker.

*Why*: the mockup shows "98%", "10%", "32%" — numbers Claude Code does not provide and which, if invented, would be a lie on the screen of someone trusting the dashboard. The spec forbids presenting them as progress.

### D7 — Color derived from model family

`claude-opus-*` → purple, `claude-sonnet-*` → orange, `claude-haiku-*` → blue, unknown → gray. A single lookup table, shared by graph, log, and legend. Every piece of information conveyed by color also appears as text (model name on the card, actor in the log).

*Why*: it matches the mockup's color coding and is the only grouping that genuinely exists in the data. Accessibility: color is never the sole carrier of information.

### D8 — Textual layout, fixed grid, and one breakpoint

Widget tree:

```
Screen
├── TitleBar            (session, cwd, branch, version)
├── LegendBar           (model families in use)
├── GraphPane           (flexible height, min 12 lines)
│   ├── MainSessionNode (model, effort, advisor, busy/idle)
│   ├── Connector
│   └── SubagentLane    (cards in a row, horizontal scroll)
├── EventLogPane        (flexible height, min 6 lines)
└── Footer
    ├── CommandLine     (cwd + session command, inert text)
    └── StatusBar       (n/m sub-agents, status, tokens, unknown lines)
```

One breakpoint: below 100 columns or 30 lines, `GraphPane` collapses to a summary line and `EventLogPane` takes the space — the log and status are what must survive.

*Why*: Textual already handles resizing, colors, focus, and headless testing (`run_test()`), which allows testing the UI without a TTY. A single breakpoint, rather than a full responsive system, keeps complexity proportional.

### D9 — Footer command line is reconstructed, and labeled as such

The transcript does not store the session's `argv`. The footer displays `<cwd> $ claude` plus whatever can be derived (`--model`, `--advisor` when `advisorModel` is present), marked as reconstructed.

*Why*: the mockup includes this line and it is useful as a context header; presenting it as the literal command would be asserting something that was not observed.

### D10 — Packaging

Python ≥ 3.12, `uv` for dependencies and execution, `src/opencow/` layout, console entry point `opencow`. Runtime: only `textual` (which pulls in `rich`). Development: `pytest`, `pytest-asyncio`, `ruff`.

*Why*: `uv` is already the de facto standard for Python CLIs and enables `uvx opencow` without global installation. Stdlib-only parsing keeps the dependency surface minimal for a tool that reads sensitive user data.

### D11 — Privacy by default

The log truncates prompts and tool results to a one-line summary, indicating the omitted length. The observer writes nothing to disk — no log file of its own in this change; errors go to a panel inside the UI itself.

*Why*: the screen may be visible during screen sharing or recordings. Full content adds nothing to the dashboard's purpose.

## Risks / Trade-offs

- **The JSONL format changes between Claude Code versions** → single boundary (D2), versioned real-transcript fixtures, unknown-line degradation with a visible counter in the status bar, and the tested version recorded in the README. The TUI never crashes on a new or renamed field; it simply shows less.
- **The layout of sub-agent transcripts (`<session-id>/subagents/`) was confirmed by observation, not documentation** → the code treats the directory as optional: if it does not exist, the sub-agent lane shows its empty state and the rest of the dashboard works.
- **200 ms polling × N files costs CPU in a session with many sub-agents** → only `.jsonl` files with recent activity are read; agents with `finished: true` leave the loop; cheap `os.stat` before any read. If it is still heavy, the interval becomes configurable.
- **Concurrent writes**: a read may catch a half-written line → partial-tail buffer (D4), specified and tested.
- **Replaying a long session's history at startup can take time** → initial load runs in an async task with the screen already rendered in a "loading" state; the in-memory log entry cap prevents unbounded growth.
- **Fidelity to the mockup vs. data honesty**: the dashboard will not have the "forks" layer or completion percentages. This is a visible difference from the reference image, taken deliberately.
- **Very small terminal**: below the breakpoint the graph disappears. Losing the graph was preferred over squeezing cards until they are unreadable.

## Migration Plan

Greenfield project, nothing in production and no data to migrate. Delivery is an installable package and a command; uninstalling removes the package. No modifications to Claude Code configuration, `settings.json`, or the `~/.claude` directory.

## Open Questions

- What idle interval defines an "idle session" in the status bar (5 s? 30 s?). We can start with 10 s and tune with real usage; it does not change the spec, architecture, or tasks.
- In-memory log entry limit (1,000 as a starting point).
