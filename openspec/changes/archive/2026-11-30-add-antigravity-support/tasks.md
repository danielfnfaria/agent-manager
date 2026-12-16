## 1. Pure domain: platform identification

- [x] 1.1 In `domain/src/event.rs` and `domain/src/fold.rs`, add optional `SessionPlatform { ClaudeCode, Antigravity }` on `Event::SessionStart` (or field `platform: Option<SessionPlatform>`) and expose `SessionState::platform()`. Ensure `domain/clippy.toml` remains intact (zero I/O, zero clock). Verify with `cargo test -p domain` and `cargo clippy -p domain --all-targets -- -D warnings`.

## 2. Anonymized Antigravity CLI fixtures

- [x] 2.1 Create real anonymized fixtures under `tests/fixtures/` representing Antigravity CLI sessions (`history.jsonl` + `brain/<id>/.system_generated/logs/transcript.jsonl`):
  - `agy_basic`: multi-turn session with `USER_INPUT`, `PLANNER_RESPONSE` (with and without `tool_calls`), `GENERIC` (`DONE`, `RUNNING`, `ERROR`), a completed sub-agent, and a running sub-agent;
  - `agy_nested`: 2-level sub-agent (`invoke_subagent` inside a sub-agent), a sub-agent resumed after `send_message`, and a sub-agent killed via `manage_subagents` (`kill`);
  - `agy_first_turn_no_id`: first-turn conversation whose entry in `history.jsonl` omits `conversationId`;
  - `agy_malformed_and_unknown`: invalid JSON line, truncated line without `\n`, `created_at` without timezone, and unknown type;
  - `agy_with_sqlite_stub`: fixture also containing a `conversation_summaries.db` file for the non-interference test.
  Verify that no sensitive/personal data appears in the fixtures (scan for real user/company paths).

## 3. Antigravity anti-corruption layer (`translation`)

- [x] 3.1 Reorganize `app/src/translation.rs` (or create `app/src/translation/{mod,claude,antigravity}.rs`) keeping Claude's public API intact and adding `Format` / `SourceKind` + `AntigravityTranslator` with optional `(session_id, directory)` context.
  - Translate `USER_INPUT` (extracting `<USER_REQUEST>` before summarizing), `PLANNER_RESPONSE` (multiple `tool_calls`, `invoke_subagent` -> `SubagentStart`, `MessageId("step-{step_index}")` for token deduplication, `model` updates, and `TurnEnd` when `status == "DONE"` with no `tool_calls`), `GENERIC` (stripping `Created At:`/`Completed At:`, handling `ERROR`/`RUNNING` -> `ToolResult`), and `SYSTEM_MESSAGE`.
  - Unwrap inner JSON quotes in `tool_calls[i].args` for 1-line previews.
  - Verify with a unit-test table covering all variants, token deduplication on multi-tool steps, malformed/timezone-less entries, and 1-line summaries (privacy).

## 4. Incremental reading and session discovery (`discovery` + `cli`)

- [x] 4.1 Extend `IncrementalReader` and `Poller` to accept the format (`SourceKind`) and initial session context (`SessionId`, `Option<String>` directory), keeping the existing Claude constructor as a shortcut/default without breaking existing tests. Verify with incremental reading, truncated line, and `restarted` tests over Antigravity fixtures.
- [x] 4.2 In `app/src/discovery.rs`, add `SourceChoice { Auto, Claude, Antigravity }` and `SourceKind { Claude, Antigravity }` on `ChosenSession` (alongside `directory: Option<String>` for Antigravity).
  - Implement Antigravity CLI discovery via `history.jsonl` (direct `conversationId` match + first-turn correlation without `conversationId` via `created_at` ±2 s and `display` text) + most recent `mtime` under `brain/<id>/.system_generated/logs/transcript.jsonl`.
  - Implement `--session ID` and automatic format detection for `--file PATH`.
  - Implement `--source auto` comparing the most recent `mtime` between Claude Code and Antigravity CLI, and `--root DIR` with automatic structure detection in `auto` mode.
  - Verify with discovery tests covering: precedence, tie/recency between Claude and Antigravity, `--source claude`/`--source antigravity`, first turn without `conversationId`, `--file` in both formats, and nonexistent targets.
- [x] 4.3 In `app/src/cli.rs` and `app/src/main.rs`, add `--source auto|claude|antigravity`, update `USAGE`, `help_text()`, and wiring into `discovery` / `Observer` / `headless`. Verify with argument-parsing tests in `cli.rs` and binary tests (`cli_binary.rs`, `discovery_binary.rs`, `headless_binary.rs`).

## 5. Antigravity sub-agents and `Observer`

- [x] 5.1 Create Antigravity sub-agent discovery (`app/src/nodes_antigravity.rs` or submodule in `nodes.rs`) driven by lines read from transcripts:
  - correlate `invoke_subagent` (`TypeName`, `Role`, `Model`, `tool_use_id`) with the `GENERIC` response (`"Created the following subagent:"` -> `conversationId`), resolving `<root>/brain/<child-id>/.system_generated/logs/transcript.jsonl` (validating `child-id` has no path separators);
  - detect `manage_subagents` (`kill` / `kill_all`) to set `stopped_by_user = Some(true)`;
  - track open/closed turns and latest actual `model` in each sub-agent's transcript (including resumption after a new `SYSTEM_MESSAGE` / `USER_INPUT` / `PLANNER_RESPONSE`), producing derived `AgentNode` / `AgentMeta` on every poll cycle;
  - support arbitrary recursion (sub-agent spawning sub-agent).
  Verify with unit and integration tests over `agy_basic` and `agy_nested`: depth 2+, running -> completed -> resumed -> running transitions, interrupted via `kill`, and staleness (`Unknown`).
- [x] 5.2 Integrate the per-source strategy into `Observer` (`Observer::start_with_source` keeping `Observer::start` for compatibility) and verify the **non-interference** test (`tests/non_interference.rs`) on `agy_with_sqlite_stub`: file tree, sizes, and `mtime` 100% unchanged after full observation (no `-wal`/`-shm` created).

## 6. Gemini families, themes, abbreviation, and title bar (TUI)

- [x] 6.1 In `app/src/tui/theme.rs` and `app/src/tui/config.rs`, add `Family::{GeminiPro, GeminiFlash, Gemini}` with default named ANSI colors (`Magenta`, `Yellow`, `Blue`) and theme keys `gemini_pro`, `gemini_flash`, `gemini`. Verify compatibility with existing partial themes and add new tests in `tui_theme.rs`.
- [x] 6.2 In `app/src/tui/layout.rs` and `app/src/tui/graph.rs`:
  - extend `abbreviate_model` for `gemini-<ver>-<variant>[-tiered][-(low|medium|high)]` -> `gem-<ver>-<variant>`, returning unrecognized names in full;
  - extend `legend_line` to include `gemini-pro`, `gemini-flash`, `gemini` only when present;
  - update `title_line` to display `Antigravity` (or `Antigravity <v>`) when `platform == Some(SessionPlatform::Antigravity)` while preserving `Claude Code <v>` for Claude Code.
  Verify with rendered-frame tests in `tui_frames.rs`, `tui_graph.rs`, and `tui_layout.rs`.

## 7. Documentation, live-session verification, and wrap-up

- [x] 7.1 Update `README.md` (mention Claude Code + Antigravity CLI, `--source`, Gemini theme keys, link to `docs/PLATFORM_ANTIGRAVITY.md`) and `docs/PLATFORM.md` (cross-link).
- [x] 7.2 Live verification (headless and `--release` PTY with `--stats`) pointing at a real `agy` session under `~/.gemini/antigravity-cli`, recording before/after CPU measurements (headless: 0.12% of 1 core, 0.047 ms/cycle, 0 unrecognized lines; PTY `--stats`: 0.06% of 1 core, `Antigravity`, `gemini-pro`, and `gem-4-neon` rendered).
- [x] 7.3 Final verification: `cargo test --workspace`, `./scripts/lint.sh`, `cargo fmt --all --check`, and `openspec validate add-antigravity-support --strict`.
