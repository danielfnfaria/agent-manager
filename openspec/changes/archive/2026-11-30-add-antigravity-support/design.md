## Context

`agent-monitor` already has a clean architectural boundary between `domain/` (pure, format-agnostic)
and `app/` (disk adapters, JSON, CLI, and TUI). Almost all Claude Code specificity is concentrated
in four places inside `app/`:

1. `app/src/discovery.rs` + `app/src/cli.rs` (`~/.claude/projects/<project>/<id>.jsonl`);
2. `app/src/translation.rs` (Claude Code JSONL -> `domain::Event`);
3. `app/src/nodes.rs` + `app/src/observer.rs` (`<session>/subagents/agent-<id>.{jsonl,meta.json}`);
4. `app/src/tui/{theme,config,layout,graph}.rs` (`opus`/`sonnet`/`haiku` families, `claude-*`
   abbreviation, `"Claude Code"` title bar label).

Empirical investigation in `docs/PLATFORM_ANTIGRAVITY.md` (measured on `agy 1.5.20`) showed that
the Antigravity CLI writes live JSONL transcripts under
`~/.gemini/antigravity-cli/brain/<conversation-id>/.system_generated/logs/transcript.jsonl`,
and uncovered key pitfalls (primarily SQLite WAL in `conversation_summaries.db` and the absence
of `conversationId` on the first prompt of a new conversation in `history.jsonl`).

## Goals / Non-Goals

**Goals**

- Live-observe Antigravity CLI (`agy`) sessions — main session, sub-agents at any depth, log,
  tokens, and status bar — with the same dashboard, same shortcuts, and same invariants (read-only,
  no invented progress, no invented fields, color never as the sole carrier).
- Preserve 100% of existing Claude Code behavior with zero regression.
- Automatically select, in default mode (`--source auto`), the most recent project session across
  Claude Code and Antigravity CLI, with `--source claude|antigravity|auto` available on the CLI.
- Color and abbreviate Gemini models legibly on light and dark terminals, with optional
  configuration in `config.toml`.
- Keep observer CPU cost in the same range measured today (~0.08%–0.20% of 1 core, well below
  the 3% ceiling).

**Non-Goals**

- Supporting Antigravity Desktop App / IDE (`~/.gemini/antigravity/`) in this change.
- Opening `conversation_summaries.db` or `conversations/*.db` (SQLite WAL).
- Querying Antigravity's local HTTP API (`ConversationService`).
- Inferring `advisor`, `gitBranch`, or `version` from external files outside the observed root:
  if the transcript does not declare them, they stay `None` (unknown/omitted). For `effort`,
  Antigravity encodes the selected level in the `PLANNER_RESPONSE.model` suffix
  (`-low`/`-medium`/`-high`/`-xhigh`/`-max`); we extract it only when that explicit suffix is
  present, keeping `None` for all other models.

## Decisions

### D1. Plain text only: never open Antigravity's SQLite databases

`conversation_summaries.db` runs in WAL mode (`writer version 2, read version 2`). Direct
measurement on `agy 1.5.20` showed that:
- `SQLITE_OPEN_READONLY` fails with `SQLITE_CANTOPEN (14)` without `-shm`;
- opening read-write would create `-shm`/`-wal` under `~/.gemini/antigravity-cli/`, violating
  the non-interference invariant;
- `?immutable=1` ignores the active `-wal` (stuck at `step_count=39` without seeing the running
  sub-agent while `transcript.jsonl` was already at `step_index=65`).

Therefore the adapter reads **only** `history.jsonl` and `transcript.jsonl`, with no SQLite
dependency whatsoever.

### D2. Source identification (`SourceKind`) and format detection

We introduce a small, explicit `SourceKind { Claude, Antigravity }` enum in `app/` (and an
optional `SessionPlatform { ClaudeCode, Antigravity }` on `domain::Event::SessionStart` /
`SessionState` strictly for title-bar labeling — with no format logic in `domain`).

- On the CLI: `--source auto | claude | antigravity` (default: `auto`).
- Meaning of `--root DIR`:
  - With `--source claude`: `DIR` is the Claude Code root (equivalent to `~/.claude`, 100%
    compatible with all existing tests).
  - With `--source antigravity`: `DIR` is the Antigravity CLI root (equivalent to
    `~/.gemini/antigravity-cli`).
  - With `--source auto` and explicit `--root DIR`: detects by the structure of `DIR` (`projects/`
    vs `brain/` or `history.jsonl`; if both or neither exist, tries both). Without `--root`,
    uses `$HOME/.claude` and `$HOME/.gemini/antigravity-cli` together.
- With `--file PATH`: inspects the path (`.../.system_generated/logs/transcript.jsonl`) and/or the
  first non-empty JSON line (`step_index` + `created_at` => Antigravity; lowercase `type` +
  `timestamp` => Claude). On an empty file, falls back to the path pattern (and Claude as a
  neutral fallback, preserving compatibility with empty-file tests).

### D3. Project discovery in Antigravity (`history.jsonl` + first-turn correlation)

Given a project directory `P` (normalized without a redundant trailing slash):
1. Read `<root>/history.jsonl` (missing file => no session found, not a fatal error).
2. Collect every `conversationId` from lines where `workspace == P` and the file
   `<root>/brain/<id>/.system_generated/logs/transcript.jsonl` exists.
3. For lines with `workspace == P`, missing `conversationId`, and `type != "slash_command"`
   (pitfall 2: first message of a new conversation), scan unassociated
   `<root>/brain/*/.system_generated/logs/transcript.jsonl` files, read only the **first line**
   (`step_index == 0`, `type == "USER_INPUT"`), and match if `|created_at - timestamp_ms| <= 2s`
   and `content` contains `display`.
4. Pick the conversation whose `transcript.jsonl` has the highest `mtime` (breaking ties by
   greatest path).

In `--source auto` mode, compare the Claude Code candidate's `mtime` with the Antigravity CLI
candidate's `mtime` and choose the newer one. If only one source has a session for the project,
use it without complaining about the other. If neither does, report both searched directories and
exit with code 1.

With `--session ID`:
- Validate `ID` contains no path separators (`/`, `\`, `.`, `..`).
- In Antigravity, check `<root>/brain/<ID>/.system_generated/logs/transcript.jsonl` directly.
- In `auto` mode, look in both Claude Code and Antigravity (both IDs are disjoint UUIDs).

### D4. Antigravity anti-corruption layer (`translation/antigravity.rs`)

`IncrementalReader` carries a `Translator` parameterized by `SourceKind` (or enum
`FormatTranslator::{Claude(ClaudeTranslator), Antigravity(AntigravityTranslator)}`) with
optional session context (`session_id`, `directory`) injected at creation — because, unlike
Claude Code, Antigravity `transcript.jsonl` lines do not repeat `sessionId` or `cwd`.

Mapping from Antigravity lines to `domain::Event`:

- **First recognized line** emits `Event::SessionStart { timestamp, session, directory, git_branch: None, version: None, platform: Some(SessionPlatform::Antigravity) }` (once per file).
- `type == "USER_INPUT"`: extracts the body between `<USER_REQUEST>` and `</USER_REQUEST>` (if
  present), summarizes to 1 line -> `Event::UserPrompt`.
- `type == "PLANNER_RESPONSE"`:
  - `message_id = Some(MessageId::new(format!("step-{step_index}")))` (guarantees single token
    counting even when one line produces multiple `tool_calls` events).
  - `tokens`: present when `input_tokens` and `output_tokens` exist (`cache_read = cache_read_tokens.unwrap_or(0)`, `cache_creation = 0`).
  - If `tool_calls` is present and non-empty:
    - For each call `i` (with `tool_use = ToolUseId::new(format!("step-{step_index}-call-{i}"))`):
      - If `name == "invoke_subagent"`: emit `Event::SubagentStart` with `kind = arg("TypeName")`,
        `description = arg("Role")`, `model = arg("Model")` (when different from `"inherit"`).
      - Otherwise: emit `Event::ToolUseStart` with `name` and `argument` (unwrapping inner JSON
        quotes from string values in `args`, checking common fields such as `CommandLine`,
        `Path`, `Query`, `query`, `Prompt`, `toolSummary`, `Action`, `Target`, etc.).
    - If the line also carries `model`, update the main session's model (emitting a lightweight
      `AssistantTurn` **or** applying `model` before the calls — note: an `AssistantTurn` with
      the same `message_id` + `ToolUseStart` with the same `message_id` does not double-count
      tokens thanks to deduplication in `SessionState::count`, though it adds an extra log entry;
      let's check the cleanest option: in Claude Code, the model arrives on the text/thinking
      `assistant` line before `tool_use`, whereas in Antigravity a single `PLANNER_RESPONSE` line
      combines thinking + model + tokens + `tool_calls`. Emitting `AssistantTurn` **only** when
      there are no `tool_calls` would leave `state.model()` as `None` while the session is only
      making tool calls. Clean, low-noise solution: emit `Event::AssistantTurn` when `tool_calls`
      is empty **or** when `model` has not been announced yet / changed in the session. That way
      the root node shows the model immediately on step 1, tokens never duplicate thanks to
      `step-{step_index}`, and the log is not cluttered with repeated `assistant` entries on
      every tool call).
  - If `tool_calls` is absent or empty and `status == "DONE"`:
    - Emit `Event::AssistantTurn` (with `model`, `effort: None`, `advisor: None`, `message`,
      `tokens`) followed by `Event::TurnEnd { timestamp }`.
- `type == "GENERIC"`:
  - Strip leading `Created At: ...` / `Completed At: ...` lines before summarizing.
  - If `status == "ERROR"` and `error` is present, summarize `error`; otherwise summarize
    `content` (and if `status == "RUNNING"`, include an in-progress indicator).
  - Emit `Event::ToolResult { timestamp, tool_use, summary }`.
- `type == "SYSTEM_MESSAGE"`:
  - If it arrives with `sender=<child-id>` (message from a sub-agent to its parent), should it
    emit `Event::SubagentEnd` or `Event::ToolResult`? Careful: a sub-agent message may be a
    question or partial update, **not** necessarily the final completion; the sub-agent's state
    comes from its own transcript (D5). Therefore `SYSTEM_MESSAGE` with `sender=` enters the log
    as a summarized `ToolResult` (without forcibly closing the sub-agent), and other
    `SYSTEM_MESSAGE` entries on the parent count as `UnknownType` (except inside a sub-agent's
    transcript, where they reopen the sub-agent's turn for state tracking).
- Other unknown types -> `Translation::UnknownType` (counted); invalid JSON or missing `type` /
  RFC 3339 `created_at` -> `Translation::Malformed` (counted, never a fatal error).

### D5. Antigravity sub-agent discovery and state (recursive, without `meta.json`)

In `Observer`, we extract the sub-agent discovery strategy into a per-source enum/adapter:
- `ClaudeNodes`: keeps the existing `Discoverer` (0 changes on the Claude path).
- `AntigravityNodes`:
  - From the lines read out of any observed transcript (main or sub-agent, at any depth), detects:
    1. `invoke_subagent` calls (queues `TypeName`, `Role`, `Model`, timestamp, and `tool_use_id`
       on the parent's pending list);
    2. `GENERIC` responses whose `content` contains `Created the following subagent:` with the
       embedded JSON `{"conversationId": "<child-id>", "logAbsoluteUri": "file://..."}`: extracts
       `<child-id>` and resolves `<root>/brain/<child-id>/.system_generated/logs/transcript.jsonl`
       (using `<root>/brain/<child-id>/...` rather than blindly trusting an arbitrary path
       outside the root, ensuring portable fixtures and path safety);
    3. `manage_subagents` calls with `Action == "kill"` (extracts `ConversationIds`) or
       `Action == "kill_all"` (marks all direct children of that parent as interrupted).
  - For each discovered sub-agent, reads its `transcript.jsonl` incrementally using the same
    `IncrementalReader` (which also feeds `SessionState`: log, tokens, activity, and recursively
    discovers grandchildren if the child also calls `invoke_subagent`).
  - Builds `AgentNode` with `AgentMeta` derived **on every poll cycle** (never stuck in stale
    state):
    - `kind`: `TypeName` from the `invoke_subagent` call;
    - `description`: `Role` from the `invoke_subagent` call;
    - `model`: latest `model` seen in the child's own `PLANNER_RESPONSE`, falling back to `Model`
      from `invoke_subagent` (if ≠ `"inherit"`);
    - `parent`: `None` if a child of the main session (with `tool_use_id` correlating to the
      `Call` from `Origin::Main`), or `Some(parent_agent_id)` if a child of another sub-agent;
    - `stopped_by_user`: `Some(true)` if killed via `manage_subagents` or if the child ended with
      `status == "CANCELLED"`;
    - `finished`: `Some(true)` **if and only if** the last relevant turn event of the child closed
      its turn (`PLANNER_RESPONSE` `status == "DONE"` with no `tool_calls`) and no newer
      `SYSTEM_MESSAGE` / `USER_INPUT` / `PLANNER_RESPONSE` reopened it; otherwise `None`;
    - `transcript_mtime`: `mtime` of the child's `transcript.jsonl`; `meta_mtime`: spawn
      timestamp while the child's file has not yet appeared on disk (avoids false `Unknown` in
      the initial milliseconds).
  - Thus `domain::state::state()` and `domain::Tree::build()` work **intact**, including:
    - running sub-agent -> `Running`;
    - sub-agent finished turn -> `Completed`;
    - sub-agent resumed via `send_message` -> new `SYSTEM_MESSAGE` reopens turn -> `finished`
      returns to `None` -> `Running`;
    - killed sub-agent -> `Interrupted`;
    - stuck sub-agent with no writes past the staleness interval -> `Unknown`.

### D6. Gemini families in theme, legend, and abbreviation

In `app/src/tui/theme.rs`:
- `Family` gains three variants: `GeminiPro`, `GeminiFlash`, `Gemini` (alongside `Opus`, `Sonnet`,
  `Haiku`, `Unknown`).
- Rules in `Family::from_model` (case-insensitive):
  - `opus` -> `Opus`
  - `sonnet` -> `Sonnet`
  - `haiku` -> `Haiku`
  - contains `gemini` and (`pro` | `neon` | `ultra`) -> `GeminiPro`
  - contains `gemini` and (`flash` | `hydrogen` | `lite`) -> `GeminiFlash`
  - contains `gemini` -> `Gemini`
  - anything else / absent -> `Unknown`
- Default colors (named ANSI, 100% legible on light and dark backgrounds):
  - `gemini_pro`: `Color::Magenta`
  - `gemini_flash`: `Color::Yellow`
  - `gemini`: `Color::Blue`
- Keys in `config.toml` (`[themes.<name>]`): `gemini_pro`, `gemini_flash`, `gemini`. Partial
  themes that omit these keys inherit defaults with no warning or error.
- Legend: fixed order `opus`, `sonnet`, `haiku`, `gemini-pro`, `gemini-flash`, `gemini`,
  `unknown` — displaying **only** families actually present in the session.
- Abbreviation in `abbreviate_model`:
  - Preserves the exact current rule for `claude-(opus|sonnet|haiku)-...`.
  - For `gemini-<ver>-<variant>[-tiered][-(low|medium|high)]`, where `<ver>` is `<N>` or `<N>.<M>`
    (1–2 digits per component) and `<variant>` is one of `pro`, `flash`, `flash-lite`, `ultra`,
    `neon`, `hydrogen`: abbreviates to `gem-<ver>-<variant>` (e.g., `gemini-4-neon-high` ->
    `gem-4-neon`, `gemini-4-hydrogen-tiered-high` -> `gem-4-hydrogen`, `gemini-2.5-pro` ->
    `gem-2.5-pro`). Any other `gemini-*` name (e.g., with a date suffix or unknown variant) is
    returned **in full**.

### D7. Performance (before-and-after measurement)

Current baseline recorded in `README.md` (measured via `getrusage(RUSAGE_SELF)` on a Claude Code
session):
- Idle session with no live agents: **0.08%** of 1 core (2 draws / 12 s)
- Idle session with running agents: **0.20%** of 1 core (48 draws / 12 s)
- Busy session: **0.20%** of 1 core (48 draws / 12 s)

The Antigravity adapter reuses the exact same `IncrementalReader` with the `stat`
`(dev, inode, size)` fast path before `open`, without opening SQLite or rereading unchanged files,
and sub-agent discovery is event-driven (never scanning the entire `brain/` directory on every
200 ms tick). In the closing task we will measure `--stats` on a real Antigravity session and on
equivalent synthetic load to confirm CPU stays well below 3% (target: < 0.5%).

## Risks / Trade-offs

- **`agy` internal format may change**: `invoke_subagent` and the `"Created the following
  subagent:"` block are text strings inside `GENERIC.content`, not a versioned schema. Mitigation:
  all extraction is isolated in `app/src/translation/antigravity.rs` +
  `app/src/nodes_antigravity.rs`, backed by captured fixtures; if the format shifts, sub-agents
  or missing fields degrade gracefully without crashing the dashboard.
- **Sub-agent spawned before the parent receives `GENERIC` or resumed in an existing session**:
  because we load the full history of the main transcript before entering the loop, every
  prior `invoke_subagent` + `GENERIC` pair is correlated during initial load.
- **First-turn correlation without `conversationId` in `history.jsonl`**: if two brand-new
  sessions open in the same second with the exact same text in two terminals, the tie-breaker by
  most recent `transcript.jsonl` still picks a valid session from that workspace.
- **Clean `domain` dependencies**: `domain` keeps only `chrono` with all `domain/clippy.toml`
  restrictions intact.

## Open Questions

None. All product decisions (`auto` mode + `--source`, `agy` scope under
`~/.gemini/antigravity-cli`, Gemini families in theme/abbreviation, and OpenSpec workflow) have
been aligned with the user.
