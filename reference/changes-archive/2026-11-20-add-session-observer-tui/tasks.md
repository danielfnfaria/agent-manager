## 1. Project Skeleton

- [x] 1.1 Create `pyproject.toml` (Python ≥ 3.12, `uv`, `src/opencow/` layout, runtime `textual`, dev `pytest`/`pytest-asyncio`/`ruff`) and the `src/opencow/__init__.py` package; verify with `uv sync` followed by `uv run python -c "import opencow"` without errors.
- [x] 1.2 Add the console entry point `opencow = "opencow.cli:main"` with a `main` that only prints the version; verify with `uv run opencow --version`.
- [x] 1.3 Configure `ruff` (lint + format) and `pytest` in `pyproject.toml`; verify `uv run ruff check .` and `uv run pytest` pass in a repo with no behavior tests yet.

## 2. Transcript Fixtures

- [x] 2.1 Capture a short real session with a sub-agent and save to `tests/fixtures/session_basic/` the main transcript, the `subagents/` directory with `agent-*.jsonl` and `agent-*.meta.json`, anonymizing paths and prompt contents; verify that the files exist and are valid JSONL line by line.
- [x] 2.2 Derive edge-case fixtures from the previous one — truncated line at end of file, invalid JSON line, unknown-type line, sub-agent without `meta.json`, session without a `subagents/` directory — each in its own directory; verify with a test that simply loads each fixture and counts lines.
- [x] 2.3 Record in `README.md` the Claude Code version used to capture the fixtures; verify that the cited version matches `claude --version`.

## 3. Session Discovery

- [x] 3.1 Implement conversion from a project path to the Claude Code data directory (non-alphanumeric → `-`); verify with table-driven tests including paths with dots, spaces, and hyphens.
- [x] 3.2 Implement target resolution with precedence file > session id > project directory > `cwd`, choosing the most recently modified session; verify with tests against a temporary directory containing multiple sessions.
- [x] 3.3 Implement discovery errors (no session found, non-existent explicit target, unreadable transcript due to permissions) as domain exceptions with readable messages; verify with tests covering all three scenarios of the `session-source` spec.

## 4. Incremental Reading

- [x] 4.1 Implement the per-file async tailer: in-memory offset, `os.stat` before reading, partial-tail buffer, emitting only complete lines; verify with a test that writes a line in two chunks and asserts exactly one emission, after the second write.
- [x] 4.2 Implement truncation and rotation detection (size smaller than offset or different inode) with re-reading from zero; verify with a test that overwrites the file and asserts full reconstruction without duplicate events.
- [x] 4.3 Implement initial history loading followed by transition to live tailing without reprocessing lines; verify with a test that loads a fixture, appends two lines, and asserts exactly two new events.
- [x] 4.4 Ensure all files are opened read-only and nothing is written under the data directory; verify with a test comparing the fixture directory tree and mtimes before and after a full observation run.

## 5. Translation to Domain Events

- [x] 5.1 Define the event vocabulary (`SessionStarted`, `UserPrompt`, `AssistantTurn`, `ToolCallStarted`, `ToolCallFinished`, `SubagentStarted`, `SubagentFinished`, `TurnFinished`, `UnknownLine`) as immutable types, with optional fields explicitly absent rather than filled with defaults; verify with a test that an event without `effort` reports absence rather than a value.
- [x] 5.2 Implement the main transcript line parser covering model, effort, advisor, attribution skill, token usage, tool use, and tool result; verify with a test running the basic fixture and comparing the event sequence against an expected one.
- [x] 5.3 Implement tolerance for bad input: invalid JSON, unknown type, missing expected field — each case discarded or marked, with an unrecognized-lines counter; verify with the edge-case fixtures and spec scenarios.
- [x] 5.4 Implement the parser for sub-agent transcripts and metadata (`agentType`, `description`, `model`, `spawnDepth`, `finished`), including the missing `meta.json` case; verify with tests against the corresponding fixtures.

## 6. Derived Session State

- [x] 6.1 Implement `SessionState` as a pure reduction over events: identifier, cwd, branch, model and effort of the latest turn, advisor, busy/idle, token totals, unknown-line counters; verify with a test reducing the basic fixture and asserting every field.
- [x] 6.2 Implement sub-agent tracking in state (entry, update, completion) with activity volume based on tool call count and elapsed time, with no completion fraction; verify with a test asserting the absence of a progress field and growth of activity.
- [x] 6.3 Implement the busy/idle transition with a configurable 10 s idle interval; verify with a simulated-clock test in both directions.
- [x] 6.4 Implement the log buffer capped at 1,000 entries with a one-line summary per event, truncating prompts and tool results with an indication of omitted length; verify with a test inserting 1,100 entries and asserting oldest entries are dropped and no full body appears.

## 7. UI: Structure and Footer

- [x] 7.1 Assemble the Textual app with the widget tree from `design.md` and static sample data; verify with a headless test (`run_test()`) asserting all five regions are present.
- [x] 7.2 Implement `TitleBar` and `LegendBar` driven by state, with the legend listing only model families in use; verify with a headless test over two states with different model sets.
- [x] 7.3 Implement `CommandLine` as inert text showing the reconstructed command marked as such, and `StatusBar` showing completed over total sub-agents, session status, tokens, and unknown lines; verify with a headless test that typing text produces no input field and no effect.
- [x] 7.4 Implement the model-family color table and guarantee a text equivalent for all color-coded information; verify with a test rendering without color that still finds model and status in text.

## 8. UI: Graph and Log

- [x] 8.1 Implement `MainSessionNode` with model, effort bar, advisor when present, and busy/idle indicator, omitting absent fields; verify with a headless test over one state without advisor and another with one.
- [x] 8.2 Implement `SubagentLane` and the sub-agent card with description, type, model, meter labeled as activity, and status; verify with a headless test in running and finished states.
- [x] 8.3 Implement prioritization when there are more sub-agents than fit (running first, indicator of how many were omitted); verify with a headless test with twelve sub-agents in a narrow area.
- [x] 8.4 Implement `EventLogPane` with timestamp, colored actor, one-line summary, and auto-scroll; verify with a headless test that the newest event remains visible.
- [x] 8.5 Implement visual connectors between the main node and the sub-agent lane; verify visually by running `opencow` against a real session with sub-agents.

## 9. Interaction and UI Robustness

- [x] 9.1 Implement keybindings to quit, pause/resume auto-scroll, and toggle help, with a visible indicator when scrolling is paused; verify with a headless test triggering each keybinding and with quit returning exit code zero.
- [x] 9.2 Implement the small-terminal breakpoint (below 100 columns or 30 lines, graph collapses and log takes the space, with a notice) and resize handling without losing state; verify with a headless test at three screen sizes.
- [x] 9.3 Implement the in-UI error panel for read failures and disappearing transcripts, preserving the last state and keeping keybindings active, with no stack trace on screen; verify with a test removing the watched file during execution.

## 10. End-to-End Wiring and Delivery

- [x] 10.1 Wire discovery, tailers, parser, state, and UI into a single application, with initial loading in an async task and the screen already drawn in a "loading" state; verify by running `uv run opencow` in a directory with a real session and watching the dashboard populate.
- [x] 10.2 Implement CLI arguments `--session`, `--project`, `--file`, `--interval`, and `--version`, with readable error messages; verify by running each one and checking the chosen target and exit code.
- [x] 10.3 End-to-end verification with a real session: open `claude` in another pane, spawn two sub-agents, and confirm both appear within one second, transition to finished upon completion, and that the log, status bar, and token totals stay in sync.
- [x] 10.4 Non-interference verification: run the observer across an entire session and confirm no file under `~/.claude` was created, modified, or removed by the observer, comparing the directory tree before and after.
- [x] 10.5 Write `README.md` covering purpose, installation via `uv`, usage, dashboard screenshot, supported Claude Code version, and an explicit list of what the dashboard does not show and why; verify that a reader can install and run it following only the README.
