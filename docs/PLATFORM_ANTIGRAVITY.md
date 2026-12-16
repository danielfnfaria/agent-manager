# The platform: what Antigravity CLI (`agy`) writes, and what it means

Everything here was **verified on disk** on a machine running Antigravity CLI (`agy`) **1.5.20**,
not deduced from documentation. Where measurement and assumptions diverged, measurement wins.

> ⚠️ **None of this is a contract.** Antigravity's on-disk layout and transcript JSONL fields are
> internal and can change between releases. As with Claude Code (see [PLATFORM.md](PLATFORM.md)),
> all format translation must be confined to an anti-corruption adapter covered by captured
> fixtures: when the format changes, the dashboard shows *less*, never breaks.

## Where the files are

Default root for `agy`: `~/.gemini/antigravity-cli/`.

```
~/.gemini/antigravity-cli/
  history.jsonl                                                      ← prompt history + workspace mapping
  annotations/<conversation-id>.pbtxt                                ← optional title:"..."
  conversation_summaries.db (+ -wal, -shm)                           ← SQLite 3 (WAL mode) — DO NOT OPEN
  brain/<conversation-id>/.system_generated/logs/transcript.jsonl    ← compact live transcript (main or subagent)
  brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl ← untruncated mirror
```

Unlike Claude Code (`~/.claude/projects/<encoded-cwd>/<session>.jsonl`), Antigravity does **not**
organize transcripts by project directory. Every conversation — top-level session or subagent at
any depth — lives side by side under `brain/<conversation-id>/`.

We read **`transcript.jsonl`** (the compact mirror), not `transcript_full.jsonl`: it keeps every
JSON metadata field (`step_index`, `source`, `type`, `status`, `created_at`, `model`, token
counts, `tool_calls`, and `invoke_subagent` creation payloads) while already truncating huge tool
outputs on disk.

## Pitfall no. 1: SQLite WAL breaks the read-only invariant

`conversation_summaries.db` stores `workspace_uris`, `parent_conversation_id`, `nesting_depth`,
and `status` — which makes it tempting to read. **Do not open it.**

Measured directly on a live `agy` session:

1. Opening with `SQLITE_OPEN_READONLY` (`sqlite3 -readonly`) fails with `SQLITE_CANTOPEN (14)`
   whenever the `-shm` file does not exist (because SQLite WAL mode requires creating/mapping
   `-shm`).
2. Opening read-write would create `-shm`/`-wal` files under `~/.gemini/antigravity-cli/`,
   **violating the read-only non-interference invariant**.
3. Opening with `?immutable=1` skips `-wal` frames: during a live session, `immutable=1` reported
   `step_count = 39` and missed a running subagent while `transcript.jsonl` was already at
   `step_index = 65`.

**Consequence:** `agent-monitor` reads **only plain-text JSONL** (`history.jsonl` and
`brain/<id>/.system_generated/logs/transcript.jsonl`). Zero SQLite dependency, zero risk of
mutating WAL/SHM state, and live sub-second visibility.

## Workspace-to-session discovery (`history.jsonl`)

Each line in `history.jsonl` is a JSON object:

```json
{"display":"...","timestamp":1796028941677,"workspace":"/Users/dev/my-project","conversationId":"81f30766-0a2a-4ec5-98d2-e70f7f4ea000"}
```

Slash commands also appear with `"type":"slash_command"`.

### Pitfall no. 2: the first prompt of a new conversation omits `conversationId`

Measured on two separate brand-new conversations: the very first entry written to `history.jsonl`
carries `display`, `timestamp` (Unix epoch **milliseconds**), and `workspace`, **without**
`conversationId`. The second prompt in the same conversation includes `conversationId`.

**Correlation rule for a project directory:**

1. **Direct match:** any entry in `history.jsonl` whose `workspace` equals the target project
   directory and carries a `conversationId` whose `brain/<id>/.system_generated/logs/transcript.jsonl`
   exists.
2. **First-turn match (brand-new 1-turn conversation):** entries in `history.jsonl` matching
   `workspace` with **no** `conversationId` (and not `type == "slash_command"`) are correlated
   against `brain/*/.system_generated/logs/transcript.jsonl` files whose first line
   (`step_index: 0`, `type: "USER_INPUT"`) has a `created_at` within ±2 seconds of `timestamp`
   (epoch ms) and whose `content` contains `display`.
3. Among all matched conversations for that project, choose the one whose `transcript.jsonl` has
   the most recent `mtime` (tie-breaker: lexicographically greater path), matching Claude Code's
   selection rule.

## Transcript JSONL format (`transcript.jsonl`)

One JSON object per line, strictly monotonic by `step_index` (`0, 1, 2, ...`), with no duplicate
`step_index` values observed across 4 real sessions (219 lines total).

Observed `(source, type, status)` combinations:

| `source` | `type` | `status` | Meaning |
| --- | --- | --- | --- |
| `USER_EXPLICIT` | `USER_INPUT` | `DONE` | User prompt. `content` wraps the prompt in `<USER_REQUEST>\n...\n</USER_REQUEST>` followed by `<ADDITIONAL_METADATA>...`. |
| `MODEL` | `PLANNER_RESPONSE` | `DONE` | Model step. Carries `model`, `input_tokens`, `cache_read_tokens`, `output_tokens`, optional `thinking`, optional `content`, and optional `tool_calls` array. |
| `MODEL` | `GENERIC` | `DONE` / `RUNNING` / `ERROR` | Tool result (including background task `RUNNING` and permission/tool `ERROR` with `error` string). |
| `SYSTEM` | `SYSTEM_MESSAGE` | `DONE` | System notification, including initial task prompt in a subagent and messages delivered back from subagents (`sender=<child-id>`). |

Timestamps live in `created_at` as RFC 3339 UTC (`"2026-11-30T08:53:13Z"`).

### Pitfall no. 3: multiple `tool_calls` in a single `PLANNER_RESPONSE`

Unlike Claude Code (one `tool_use` per JSONL line), Antigravity emits an array `tool_calls` of
0..N calls on a single `PLANNER_RESPONSE` line:

```json
{
  "step_index": 10,
  "source": "MODEL",
  "type": "PLANNER_RESPONSE",
  "status": "DONE",
  "created_at": "2026-11-30T08:54:33Z",
  "model": "gemini-4-neon-high",
  "input_tokens": 2267,
  "cache_read_tokens": 15323,
  "output_tokens": 231,
  "tool_calls": [
    {"name": "run_command", "args": {"CommandLine": "\"git status -sb\"", "WaitMsBeforeAsync": "5000", "toolSummary": "\"Check git status\""}}
  ]
}
```

Two details observed on disk:

1. **Token deduplication:** a single `PLANNER_RESPONSE` produces one `AssistantTurn` (or multiple
   `ToolUseStart` / `SubagentStart` events). Using `MessageId("step-<step_index>")` guarantees
   the line's token usage is counted **once**, never multiplied by the number of `tool_calls`.
2. **Double-encoded argument strings:** values inside `tool_calls[i].args` are JSON-encoded
   strings (e.g. `"\"git status -sb\""` or `"\"/abs/path\""`). When extracting a 1-line argument
   preview, unwrap an outer JSON string if present before summarizing.
3. **No `cache_creation_tokens`:** Antigravity reports `input_tokens`, `cache_read_tokens`, and
   `output_tokens`; `cache_creation` is `0`.

### Pitfall no. 4: end of turn has no dedicated `turn_duration` line

Antigravity does not emit a separate `system / turn_duration` line:

- A turn **opens** on `USER_INPUT` (or `SYSTEM_MESSAGE` in a subagent) and stays open across any
  `PLANNER_RESPONSE` that contains non-empty `tool_calls`, and across `GENERIC` tool outputs.
- A `PLANNER_RESPONSE` with `status == "DONE"` and **no `tool_calls`** (absent or empty array)
  closes the turn (`Event::TurnEnd`).
- As with Claude Code, silence while a turn is open is **not** idleness; the same staleness
  interval (default 5 min) acts as the safeguard for a session that died mid-turn.

### Pitfall no. 5: boilerplate wrappers in `USER_INPUT` and `GENERIC`

- `USER_INPUT.content` starts with `<USER_REQUEST>\n...\n</USER_REQUEST>`. Extracting the inner
  `<USER_REQUEST>` body before `summarize()` keeps log entries readable while still enforcing the
  1-line summary / privacy invariant.
- `GENERIC.content` starts with `Created At: ...\nCompleted At: ...\n` lines (sometimes repeated
  twice). Stripping leading `Created At:` / `Completed At:` lines before `summarize()` surfaces
  the actual tool output summary. When `status == "ERROR"` and `error` is present, summarizing
  `error` surfaces the failure reason cleanly.

## Subagents

Antigravity has no `subagents/` directory and no `.meta.json` files. Each subagent is a full
conversation at `<root>/brain/<child-conversation-id>/.system_generated/logs/transcript.jsonl`.

### How parent links to child (verified live)

1. The parent emits a `PLANNER_RESPONSE` containing a tool call with `name == "invoke_subagent"`
   and `args` carrying JSON-encoded strings:
   - `TypeName` (e.g. `"\"research\""`) → agent `kind`
   - `Role` (e.g. `"\"Codebase Claude-Assumptions Auditor\""`) → agent `description`
   - `Model` (e.g. `"\"flash\""`, `"\"inherit\""`, `"\"pro\""`) → requested model fallback
2. Immediately afterward, the parent receives a `MODEL / GENERIC / DONE` step whose `content`
   contains:
   ```
   Created the following subagent:
   {
     "conversationId":  "812bff8e-0cf3-4eaf-8c12-d68112f6cc62",
     "logAbsoluteUri":  "file:///Users/dev/.gemini/antigravity-cli/brain/812bff8e-0cf3-4eaf-8c12-d68112f6cc62/.system_generated/logs/transcript.jsonl",
     "workspaceUris":  [...]
   }
   ```
3. The child's own `transcript.jsonl` can itself invoke subagents (`invoke_subagent`), yielding
   arbitrary nesting depth (depth 1, 2, 3, ...). Parentage is always known directly from the
   invoking transcript.

### Deriving subagent state without `meta.json`

Because Antigravity writes no `finished` flag file, a subagent's state is derived every round from
its own transcript's turn state, explicit kill signals in the parent, and `transcript_mtime`:

- **Interrupted:** parent invoked `manage_subagents` with `Action: "kill"` targeting this
  `conversationId` (or `Action: "kill_all"`), or the child transcript ends with `status: "CANCELLED"`.
- **Completed:** the child's own turn is closed (it reached a `PLANNER_RESPONSE` with
  `status == "DONE"` and no `tool_calls`, and has received no newer `SYSTEM_MESSAGE` /
  `USER_INPUT` / `PLANNER_RESPONSE` after it).
- **Running:** not interrupted, turn is still open (including a freshly spawned child whose
  transcript has just been created or has no `PLANNER_RESPONSE` yet), **and** `transcript_mtime`
  (or parent's spawn timestamp while the child file is being created) is within the staleness
  interval.
- **Resumed:** if the parent later calls `send_message` to the child, a new `SYSTEM_MESSAGE`
  arrives in the child's `transcript.jsonl`, reopening its turn → state returns to **Running**
  automatically, with no stale completion memory.
- **Unknown:** turn is open and `transcript_mtime` is older than the staleness interval.

The child's **actual** `model` comes from the child's own `PLANNER_RESPONSE.model` once observed
(e.g. `gemini-4-hydrogen-tiered-high`), falling back to the `Model` argument in `invoke_subagent`
only if non-`"inherit"` and the child has not yet emitted a turn (never inventing a model name
when `"inherit"` or absent).

## Swarm workers (`/swarm`)

Antigravity's native `/swarm` feature spawns workers as sibling conversations under
`brain/<conversation_id>/.system_generated/logs/transcript.jsonl`, linked via the `swarm` tool
rather than `invoke_subagent`:

1. **Spawning (`swarm` `action: "add"`):**
   - `PLANNER_RESPONSE.tool_calls` contains `{"name": "swarm", "args": {"action": "\"add\"", "name": "\"code-scout\"", "brief": "\"...\"", ...}}` (with optional `"model"`, `"workspace"`, `"n"`, `"tasks"`).
   - The `MODEL / GENERIC / DONE` tool result contains a JSON payload (after `Created At:` / `Completed At:` headers):
     ```json
     {"status":"added","name":"code-scout","model":"gemini-4-neon-high","model_display_name":"Gemini 4 Neon (High)","conversation_id":"ab29a548-297f-46f3-98ab-29992b9197a8","open_board":"...","note":"..."}
     ```
   - Workers may themselves add helpers via `swarm` `action: "add"` or spawn subagents via `invoke_subagent`, producing arbitrary nesting depth.
2. **Sleeping on the board (`swarm_wait`):**
   - Swarm workers end their active turn by calling `swarm_wait` (`PLANNER_RESPONSE` with `tool_calls` containing `swarm_wait`, followed by `GENERIC` `"Waiting for a message that calls on you by name, or on @all posted after #N."`).
   - While parked in `swarm_wait` (including a stall monitor running a daemon cron via `schedule` with `IsDaemon: true`), the worker transitions to **Completed** (`done`). When a new `SYSTEM_MESSAGE` wakes it (board mention or cron tick), its turn reopens and it returns to **Running** (`active`).
3. **Permanent termination (`swarm` `action: "kill"`):**
   - The `GENERIC` tool result emits `{"status":"killed","name":"code-scout"}`.
   - Killed workers transition unconditionally to **Interrupted** (`stopped`), even if they were parked in `swarm_wait`. Killing a swarm worker does not kill swarm helpers it previously added.
4. **Board system notifications:**
   - The coordinator and workers receive `SYSTEM / SYSTEM_MESSAGE` lines wrapped in prose plus `<SYSTEM_MESSAGE>...</SYSTEM_MESSAGE>`, including `[board] the latest message is #N (you have read up to #M)...` (which omit `sender=`). These are recognized as system notifications and unwrapped to the inner `<SYSTEM_MESSAGE>` block.

## Observed model identifiers

Measured in real `agy` 1.5.20 transcripts:

- `gemini-4-neon-high` (Pro / frontier tier)
- `gemini-4-hydrogen-high`, `gemini-4-hydrogen-tiered-high` (Flash / fast tier)

Antigravity can also route to standard Gemini identifiers (`gemini-3-pro`, `gemini-3-flash`,
`gemini-2.5-pro`, `gemini-2.5-flash`, `gemini-2.5-flash-lite`) as well as Claude models
(`claude-opus-*`, `claude-sonnet-*`, `claude-haiku-*`).

## What does **not** exist in Antigravity transcripts

- **No subagent progress percentage.** Just as in Claude Code, no field reports completion fraction.
- **Reasoning effort lives in the model suffix:** Antigravity does not write a separate `effort`
  key, but appends the selected effort tier (`-low`, `-medium`, `-high`, `-xhigh`, `-max`) to
  `PLANNER_RESPONSE.model` (e.g. `gemini-4-neon-high` → `effort = "high"`). Models without an
  effort suffix (e.g. `gemini-2.5-flash`) leave `effort` as `None` (`unknown`).
- **No `advisorModel`, `gitBranch`, or CLI `version` fields** inside `transcript.jsonl`. These
  stay `None` (rendered as unknown or omitted per spec — never invented).
- **No `/color` session-color event** in Antigravity transcripts (the panel's own `/color` command
  console still works normally).
- **No network calls needed.** Although `agy` exposes a local `ConversationService` HTTP API while
  running, `agent-monitor` remains 100% offline and filesystem read-only, matching the spec.
