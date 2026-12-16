## MODIFIED Requirements

### Requirement: Target session discovery

On startup, the system SHALL resolve exactly one session transcript to observe, from — in order of precedence — an explicit file path, an explicit session identifier, an explicit project directory, or the current working directory.

The system SHALL support two session sources: **Claude Code** (default root `~/.claude`) and **Antigravity CLI** (`agy`, default root `~/.gemini/antigravity-cli`), selectable via `--source auto|claude|antigravity` with default `auto`.

When resolving by working directory or project directory:
- for Claude Code, the system SHALL apply the same naming convention Claude Code uses to derive the project directory from the path, selecting the most recently modified session;
- for Antigravity CLI, the system SHALL locate sessions associated with the project directory from `history.jsonl` and `brain/<id>/.system_generated/logs/transcript.jsonl` (including first-turn conversations whose `history.jsonl` entry does not yet include `conversationId`), selecting the session whose transcript was modified most recently;
- in `auto` mode, when both sources have sessions for the project, the system SHALL choose the session modified most recently across both sources.

When resolving by explicit file (`--file`), the system SHALL identify the transcript format (Claude Code or Antigravity CLI) without requiring `--source`.

#### Scenario: Resolve by current directory

- **WHEN** the user starts the observer without arguments inside a directory that has recorded sessions
- **THEN** the observer tracks the most recently modified session for that project and displays which session it chose

#### Scenario: Auto mode picks the most recent session across Claude Code and Antigravity

- **WHEN** the user starts the observer without `--source` (or with `--source auto`) in a directory that has both Claude Code and Antigravity CLI sessions
- **THEN** the observer tracks the session with the most recently modified transcript across both sources

#### Scenario: Explicit source selection

- **WHEN** the user passes `--source antigravity` (or `--source claude`) in a directory that has sessions from both sources
- **THEN** the observer considers only the requested source and never falls back to the other source

#### Scenario: First Antigravity conversation without conversationId in history

- **WHEN** a new Antigravity CLI conversation has only one turn and the corresponding line in `history.jsonl` has `workspace`, `display`, and `timestamp` without `conversationId`
- **THEN** the observer correlates that entry to the matching transcript under `brain/` by creation timestamp and initial text of the first step, and tracks it normally

#### Scenario: Explicit session identifier

- **WHEN** the user provides a session identifier
- **THEN** the observer tracks that exact session — in Claude Code or Antigravity CLI, according to the active source — even if it is neither the most recent nor from the current directory

#### Scenario: No session found

- **WHEN** no transcript exists for the resolved target
- **THEN** the observer reports in legible text that there is no session to observe, indicates where it looked, and exits with a non-zero exit code

#### Scenario: Nonexistent explicit target

- **WHEN** the user provides a file, identifier, or directory that does not exist
- **THEN** the observer reports the invalid target and exits with a non-zero exit code without falling back to another session

### Requirement: Translation to a stable event vocabulary

The system SHALL translate each recognized transcript line — whether in Claude Code format or Antigravity CLI JSONL format — into an event from its own vocabulary, covering at minimum: session start, user prompt, assistant turn, tool use start, tool result, sub-agent start, sub-agent end, and turn end.

No consumer of the event stream SHALL depend on the raw shape of transcript lines.

In the Antigravity CLI format:
- a `PLANNER_RESPONSE` line with multiple entries in `tool_calls` SHALL emit one event per call without multiplying the token count for that step;
- a `PLANNER_RESPONSE` line with completed `status` and no `tool_calls` SHALL close the turn;
- fields that the Antigravity CLI transcript does not provide (such as `advisor`, `gitBranch`, and version, or `effort` when the model identifier carries no explicit level suffix) SHALL remain marked as absent and never be invented.

#### Scenario: Unknown line type

- **WHEN** the transcript contains a line of a type the observer does not recognize
- **THEN** the line is ignored without error, without interrupting reading, and is tallied in an unrecognized-lines counter

#### Scenario: Malformed line

- **WHEN** a transcript line is not valid JSON or lacks expected fields for its type
- **THEN** the observer discards it, continues reading subsequent lines, and records the occurrence

#### Scenario: Missing expected field

- **WHEN** a recognized event omits an optional field (for example, effort level or advisor model)
- **THEN** the event is emitted with that field marked as absent, and never with an invented value

#### Scenario: Antigravity step with multiple tools does not multiply tokens

- **WHEN** an Antigravity CLI transcript contains a `PLANNER_RESPONSE` line with three `tool_calls` entries and token counters
- **THEN** all three tool uses are emitted and the tokens for that `step_index` are summed only once

#### Scenario: Turn end in Antigravity

- **WHEN** an Antigravity CLI transcript receives `USER_INPUT`, followed by steps with `tool_calls`, and finally a `PLANNER_RESPONSE` with `status: "DONE"` and no `tool_calls`
- **THEN** the session stays busy during the intermediate steps and transitions to idle upon observing the final `PLANNER_RESPONSE` without `tool_calls`

### Requirement: Sub-agents as observable nodes

The system SHALL detect sub-agents of the observed session — in Claude Code from sub-agent transcripts and their accompanying metadata, and in Antigravity CLI from `invoke_subagent` calls and sibling transcripts under `brain/<id>/.system_generated/logs/transcript.jsonl` — and SHALL expose for each: identifier, agent kind, task description, model, depth, spawning agent identifier, start timestamp, state, and volume of observed activity.

A sub-agent's state SHALL be one of four values: **running**, **completed**, **interrupted** (when metadata or parent signals indicate interruption by the user), and **unknown**.

In Claude Code, metadata only records completion **after** the agent finishes: while it is running, the completion field does not exist, so the absence of that field SHALL be read as **running**, not as an indeterminate state. The liveness signal SHALL be the more recent of the agent's last transcript write timestamp and last metadata write timestamp.

In Antigravity CLI, each sub-agent's state SHALL be derived from its own transcript's turn state, explicit cancellation/termination signals (`manage_subagents` with `kill`/`kill_all` or a cancelled step), and the transcript's modification time:
- a sub-agent with a closed turn (completed `PLANNER_RESPONSE` with no `tool_calls`, and no subsequent stimulus) SHALL appear as **completed**;
- a sub-agent with an open turn and a liveness signal within the staleness interval SHALL appear as **running**;
- a resumed sub-agent (for example after `send_message` opens a new step in its transcript) SHALL return to **running**;
- an interrupted sub-agent SHALL appear as **interrupted**.

An agent with no completion record whose liveness signal is older than the **staleness interval** SHALL transition to **unknown**, so an agent that died without recording completion does not remain active indefinitely. The staleness interval SHALL be configurable and SHALL default to five minutes.

The system SHALL NOT treat the unknown state as "running".

The spawning agent identifier SHALL come from metadata when present and, in its absence, from correlating the tool call that created the agent with the transcript in which that call appears; an agent whose call appears in the main transcript SHALL have the main session as its parent.

Sub-agents appearing during observation SHALL show up without restarting the observer, at any depth.

#### Scenario: New sub-agent during the session

- **WHEN** the observed session spawns a sub-agent
- **THEN** within one second the sub-agent appears in session state with its kind, description, and model, in the "running" state

#### Scenario: Sub-agent completes

- **WHEN** the sub-agent finishes
- **THEN** its state transitions to "completed" and its activity volume stops growing

#### Scenario: Metadata not yet written

- **WHEN** a sub-agent's transcript already exists but its metadata does not yet exist
- **THEN** the sub-agent appears with its identifier and "running" state, with still-unknown fields marked absent, and is completed once metadata appears

#### Scenario: Sub-agent of a sub-agent

- **WHEN** a sub-agent spawns another sub-agent
- **THEN** the new agent is exposed with greater depth and with the spawning agent's identifier rather than the main session's

#### Scenario: Antigravity sub-agent with nesting and resumption

- **WHEN** an Antigravity CLI session spawns a sub-agent via `invoke_subagent`, it finishes its turn, and later receives a new message reopening its transcript
- **THEN** the sub-agent transitions from "running" to "completed" upon closing the turn and returns to "running" when resumed, preserving its actual parentage in the tree

#### Scenario: Interrupted by the user

- **WHEN** the sub-agent's metadata (or a `manage_subagents` `kill`/`kill_all` call in Antigravity CLI) indicates it was interrupted
- **THEN** the exposed state is "interrupted", distinct from "completed"

#### Scenario: Agent still running

- **WHEN** the sub-agent has no completion record and its liveness signal is within the staleness interval
- **THEN** the exposed state is "running", and the agent is counted as active

#### Scenario: Agent with no liveness signal

- **WHEN** the sub-agent has no completion record and its liveness signal is older than the staleness interval
- **THEN** the exposed state is "unknown", and the agent is not counted as running

#### Scenario: Resumed agent

- **WHEN** an already-completed sub-agent's metadata is rewritten without a completion record and its transcript has not been written to for longer than the staleness interval, but the metadata rewrite falls within that interval
- **THEN** the exposed state is "running", and the agent is counted as active

### Requirement: Side-effect-free observation

The system SHALL open all session files read-only, SHALL NOT create, modify, move, or delete any file under the Claude Code data directory or under the Antigravity CLI data directory (including never creating `-wal`/`-shm` files for SQLite databases), and SHALL NOT make any network access.

#### Scenario: Data directory untouched

- **WHEN** the observer runs for an entire session
- **THEN** no file under the Claude Code data directory is created, modified, or deleted by the observer

#### Scenario: Unreadable transcript

- **WHEN** the target transcript cannot be read due to missing permissions
- **THEN** the observer reports the error legibly and exits with a non-zero exit code without attempting to change permissions

#### Scenario: No writes under the Antigravity CLI directory

- **WHEN** the observer tracks a static copy of an Antigravity CLI directory containing `history.jsonl`, `brain/`, and `conversation_summaries.db`
- **THEN** at the end of observation the file tree, file sizes, and modification timestamps remain identical, with no auxiliary files created
