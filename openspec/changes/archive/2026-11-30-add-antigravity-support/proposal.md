## Why

`agent-monitor` currently observes only Claude Code sessions (`~/.claude/projects/`), with
discovery, transcript translation, sub-agent discovery, model families (`opus`/`sonnet`/`haiku`),
and title-bar labeling coupled to that format. Users of the **Antigravity CLI (`agy`)** — whose
transcripts live under `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`
— cannot use the dashboard to follow `agy` sessions or sub-agent trees.

## What Changes

- **Source support for Antigravity CLI (`agy`)**, reading plain text only under
  `~/.gemini/antigravity-cli/` (`history.jsonl` and `brain/<id>/.system_generated/logs/transcript.jsonl`),
  **without** opening SQLite databases (`conversation_summaries.db`) and **without** network calls,
  strictly preserving the read-only / zero-side-effect invariant.
- **CLI source selection (`--source`)**:
  - `--source auto` (default): when discovering by project/working directory, compares the most
    recent Claude Code session with the most recent Antigravity CLI session and picks the one
    modified most recently; with `--session ID`, searches both Claude Code and Antigravity; with
    `--file PATH`, auto-detects the format from content/path.
  - `--source claude` and `--source antigravity`: restrict discovery and the meaning of `--root`
    to the chosen source.
- **Anti-corruption layer for Antigravity JSONL**: translates `USER_INPUT`, `PLANNER_RESPONSE`
  (including multiple `tool_calls` on one line, token deduplication by `step_index`, and turn end
  when `status == "DONE"` without `tool_calls`), `GENERIC` (results, `RUNNING`, and `ERROR`), and
  `SYSTEM_MESSAGE` into the same `domain::Event` vocabulary.
- **Antigravity sub-agents in a recursive tree**: discovered from `invoke_subagent` calls and
  `GENERIC` responses containing `conversationId` / `logAbsoluteUri`, following sibling
  transcripts under `brain/<child-id>/` to any depth, with state derived from each sub-agent's
  own turn, `manage_subagents` signals (`kill`/`kill_all`), and `mtime`.
- **Gemini model families in the TUI and `config.toml`**: adds `gemini_pro` (`gemini-pro`),
  `gemini_flash` (`gemini-flash`), and `gemini` (`gemini`) alongside `opus`, `sonnet`, `haiku`,
  and `unknown`, with named ANSI colors legible on light and dark terminals, conservative
  abbreviation of `gemini-*` names, and source identification (`Antigravity` / `Claude Code`) in
  the title bar.
- **Empirical documentation and fixtures**: `docs/PLATFORM_ANTIGRAVITY.md` (already measured on
  disk on `agy 1.5.20`) and anonymized fixtures under `tests/fixtures/` covering a basic session,
  nested sub-agents, a resumed agent, a closed/interrupted agent, malformed lines, and a first
  conversation lacking `conversationId` in `history.jsonl`.
- **Out of scope**: Antigravity Desktop App / IDE (`~/.gemini/antigravity/`), reading
  `conversation_summaries.db` (SQLite WAL), HTTP integration with `ConversationService`, and
  inventing absent fields (`advisor`, `gitBranch`, `version` — and `effort` when the model name
  carries no explicit effort suffix — remain absent when the transcript does not record them).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `session-source`: generalizes discovery across multiple sources (`auto`, `claude`,
  `antigravity`), adds translation of the Antigravity CLI JSONL format, sub-agent discovery by
  cross-transcript references under `brain/`, and extends the non-interference guarantee to the
  Antigravity CLI data directory as well.
- `observer-tui`: extends "Colors by role" to cover Gemini model families in addition to Claude
  families, and updates the title bar to identify the observed source (`Claude Code` or
  `Antigravity`) rather than assuming Claude Code exclusively.
- `theme-config`: adds the `gemini_pro`, `gemini_flash`, and `gemini` color keys to user-declared
  themes while preserving full backward compatibility with existing partial themes.

## Impact

- `docs/PLATFORM_ANTIGRAVITY.md`: empirical record of the format and the 7 pitfalls measured on
  `agy 1.5.20`.
- `domain/src/event.rs` and `domain/src/fold.rs`: optional source-identification field
  (`SessionSource` or `provider`) on `Event::SessionStart` / `SessionState`, keeping the domain
  100% pure (no I/O or clock).
- `app/src/source.rs` (new) + `app/src/translation.rs` / `app/src/translation_antigravity.rs`
  (or submodule `translation/{mod,claude,antigravity}.rs`): clean separation between both formats
  behind a single internal contract.
- `app/src/discovery.rs` and `app/src/cli.rs`: `--source auto|claude|antigravity`, discovery in
  `~/.gemini/antigravity-cli/` via `history.jsonl` + `brain/`, and selecting the most recent
  session in `auto` mode.
- `app/src/nodes.rs` and `app/src/observer.rs`: per-source node discovery (Claude via
  `subagents/*.meta.json`; Antigravity via `invoke_subagent` → `brain/<child-id>/`).
- `app/src/tui/theme.rs`, `app/src/tui/config.rs`, `app/src/tui/layout.rs`,
  `app/src/tui/graph.rs`: `GeminiPro`/`GeminiFlash`/`Gemini` families, `gemini-*` model
  abbreviation, and title-bar source label.
- No new dependencies (no `rusqlite`, no HTTP client).
- Main risk: regressions in Claude Code discovery/translation or breaking the read-only invariant
  in the `agy` directory — mitigated by keeping all 343 existing tests green and replicating the
  non-interference test over a static copy of Antigravity fixtures.
