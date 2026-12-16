# session-source Specification

## Purpose

Discovers which Claude Code session to observe, reads the transcripts of that session and its sub-agents as they are written, and exposes a stable event stream plus derived session state, isolating the rest of the system from the unstable internal format of those files.

## Requirements

### Requirement: Target session discovery

On startup, the system SHALL resolve exactly one session transcript to observe, from — in order of precedence — an explicit file path, an explicit session identifier, an explicit project directory, or the current working directory.

The system SHALL support two session sources: **Claude Code** (default root `~/.claude`) and **Antigravity CLI** (`agy`, default root `~/.gemini/antigravity-cli`), selectable via `--source auto|claude|antigravity` with default `auto`.

When resolving by the current working directory or a project directory:
- for Claude Code, the system SHALL apply the same naming convention Claude Code uses to derive the project directory from the path, choosing the most recently modified session;
- for Antigravity CLI, the system SHALL locate sessions associated with the project directory from `history.jsonl` and `brain/<id>/.system_generated/logs/transcript.jsonl` (including first-turn conversations whose entry in `history.jsonl` does not yet include `conversationId`), choosing the session whose transcript was modified most recently;
- in `auto` mode, when both sources have sessions for the project, the system SHALL choose the most recently modified session across both sources.

When resolving by an explicit file (`--file`), the system SHALL identify the transcript format (Claude Code or Antigravity CLI) without requiring `--source`.

The system SHALL accept the `--auto` option to automatically detect the active source (**Claude Code** or **Antigravity CLI**) and the best matching session for the current working directory (or the directory specified by `--project`) and connect to it immediately, without requiring manual selection.

In `--auto` mode:
- the system SHALL normalize and canonicalize the target directory (resolving symlinks and trailing slashes) to find sessions recorded under either the literal or canonical path;
- if the target directory has no direct session, the system SHALL walk up ancestor directories to the nearest ancestor that has sessions, stopping at the Git repository root (`.git`, inclusive) when inside a repository and keeping the search strictly below `$HOME` (never climbing up to `$HOME` from a subdirectory);
- the system SHALL prioritize actively running sessions — with an open turn in the main transcript or a running sub-agent, within the staleness threshold — over idle sessions modified more recently; when no active session exists, it SHALL fall back to the most recently modified session among the candidates found;
- `--auto` SHALL be combinable with `--source auto|claude|antigravity`, `--project DIR`, `--root DIR`, `--headless` (and its options), and `--stats`;
- the system SHALL NOT accept `--auto` combined with an explicit target (`--file`, `--session`, or positional `TARGET` argument): in that combination, it SHALL report a usage error with the usage summary and exit with exit code `2`.

#### Scenario: Resolve by current directory

- **WHEN** the user starts the observer without arguments inside a directory that has recorded sessions
- **THEN** the observer attaches to that project's most recently modified session and displays which session it chose

#### Scenario: Auto mode picks the most recent session between Claude Code and Antigravity

- **WHEN** the user starts the observer without `--source` (or with `--source auto`) in a directory that has sessions from both Claude Code and Antigravity CLI
- **THEN** the observer attaches to the session with the most recently modified transcript across both sources

#### Scenario: Explicit source selection

- **WHEN** the user passes `--source antigravity` (or `--source claude`) in a directory that has sessions from both sources
- **THEN** the observer considers only the requested source and never falls back to the other source

#### Scenario: First Antigravity conversation without conversationId in history

- **WHEN** a new Antigravity CLI conversation has only one turn and its corresponding line in `history.jsonl` has `workspace`, `display`, and `timestamp` without `conversationId`
- **THEN** the observer correlates that entry to the corresponding transcript under `brain/` by creation timestamp and initial first-step text, and attaches to it normally

#### Scenario: Explicit session identifier

- **WHEN** the user provides a session identifier
- **THEN** the observer attaches to that exact session — in Claude Code or Antigravity CLI, according to the active source — even if it is neither the most recent nor in the current directory

#### Scenario: No session found

- **WHEN** no transcript exists for the resolved target
- **THEN** the observer reports in readable text that there is no session to observe, indicates where it searched, and exits with a non-zero exit code

#### Scenario: Non-existent explicit target

- **WHEN** the user provides a file, identifier, or directory that does not exist
- **THEN** the observer reports the invalid target and exits with a non-zero exit code, without falling back to another session

#### Scenario: --auto mode detects source and session in current directory and connects immediately

- **WHEN** the user starts the observer with `--auto` in a directory that has a Claude Code or Antigravity CLI session
- **THEN** the observer automatically detects the active source and best matching session and connects immediately without requiring manual selection

#### Scenario: --auto mode prioritizes running session over more recent idle session

- **WHEN** the user starts the observer with `--auto` in a directory that has a recently modified idle session and another session with an open turn or running sub-agent within the staleness threshold
- **THEN** the observer selects and attaches to the actively running session, even if the idle session's main transcript has a newer modification time

#### Scenario: --auto mode resolves symlinks and subdirectories up to the repository root

- **WHEN** the user starts the observer with `--auto` from a subdirectory or symlinked path inside a Git repository (`.git`) whose session is recorded at the repository root
- **THEN** the observer canonicalizes the path, climbs up to the matching ancestor within the repository root and strictly below `$HOME`, and attaches to that project's session

#### Scenario: --auto mode does not climb to $HOME from a subdirectory without sessions

- **WHEN** the user starts the observer with `--auto` in a subdirectory below `$HOME` with no sessions of its own or in ancestors below `$HOME`, even if `$HOME` has recorded sessions
- **THEN** the observer does not inherit `$HOME`'s session and exits with an error reporting that no session was found

#### Scenario: --auto mode rejects combination with an explicit target

- **WHEN** the user starts the observer combining `--auto` with `--file`, `--session`, or a positional `TARGET` argument
- **THEN** the observer rejects the combination with a usage error message accompanied by the usage summary and exits with exit code `2`

#### Scenario: --auto mode combined with filters and execution modes

- **WHEN** the user starts the observer combining `--auto` with `--source`, `--project`, `--root`, `--headless`, or `--stats`
- **THEN** the observer accepts the combination, applies automatic discovery respecting the specified source, directory, and root, and runs in the requested mode

### Requirement: Live incremental reading

The system SHALL read the session transcript incrementally, delivering new events as the file grows, without re-reading what has already been processed.

An incomplete line at the end of the file SHALL be buffered and reprocessed once complete, never emitted partially or discarded.

The delay between a line being written and the corresponding event becoming available SHALL be at most one second under normal conditions.

#### Scenario: New lines during the session

- **WHEN** the observed session writes new lines to the transcript
- **THEN** the corresponding events become available within one second, each exactly once

#### Scenario: Partially written line

- **WHEN** the observer reads the file at the moment a line is only partially written
- **THEN** no event is emitted for that line, and the full event is emitted as soon as the remainder of the line is written

#### Scenario: Truncated or replaced transcript

- **WHEN** the observed file shrinks or is replaced
- **THEN** the observer restarts reading the file from the beginning and rebuilds state, without freezing or exiting

### Requirement: History load on startup

When starting on a session that is already in progress or already finished, the system SHALL process the existing transcript content before entering follow mode, so that the displayed state reflects the entire session rather than only what happens from that point onward.

#### Scenario: Session already in progress

- **WHEN** the observer starts on a session that already has history
- **THEN** the initial displayed state already contains the sub-agents, statistics, and latest log entries from history before any new event arrives

### Requirement: Translation to a stable event vocabulary

The system SHALL translate each recognized transcript line — whether in Claude Code format or Antigravity CLI JSONL format — into an event from its own vocabulary, which at minimum covers: session start, user prompt, assistant turn, tool use start, tool result, sub-agent start, sub-agent end, and turn end.

No consumer of the event stream SHALL depend on the raw shape of transcript lines.

In Antigravity CLI format:
- a `PLANNER_RESPONSE` line with multiple entries in `tool_calls` SHALL emit one event per call without multiplying the token count for that step;
- a `PLANNER_RESPONSE` line with a completed `status` and no `tool_calls` SHALL end the turn;
- fields that the Antigravity CLI transcript does not provide (such as `advisor`, `gitBranch`, and version, or `effort` when the model identifier carries no explicit level suffix) SHALL remain marked as missing and never be fabricated.

#### Scenario: Unknown line type

- **WHEN** the transcript contains a line of a type the observer does not recognize
- **THEN** the line is ignored without error, without interrupting reading, and is counted in an unrecognized-lines counter

#### Scenario: Malformed line

- **WHEN** a transcript line is not valid JSON or lacks the expected fields for its type
- **THEN** the observer discards it, continues reading subsequent lines, and records the occurrence

#### Scenario: Expected field missing

- **WHEN** a recognized event lacks an optional field (for example, effort level or advisor model)
- **THEN** the event is emitted with that field marked as missing, never with a fabricated value

#### Scenario: Antigravity step with multiple tools does not multiply tokens

- **WHEN** an Antigravity CLI transcript contains a `PLANNER_RESPONSE` line with three entries in `tool_calls` and token counters
- **THEN** all three tool uses are emitted and the tokens for that `step_index` are summed only once

#### Scenario: End of turn in Antigravity

- **WHEN** an Antigravity CLI transcript receives `USER_INPUT`, followed by steps with `tool_calls`, and finally a `PLANNER_RESPONSE` with `status: "DONE"` and no `tool_calls`
- **THEN** the session is busy during the intermediate steps and transitions to idle upon observing the final `PLANNER_RESPONSE` without `tool_calls`

### Requirement: Sub-agents as observable nodes

The system SHALL detect the sub-agents of the observed session — in Claude Code from sub-agent transcripts and their accompanying metadata, and in Antigravity CLI from `invoke_subagent` calls and sibling transcripts under `brain/<id>/.system_generated/logs/transcript.jsonl` — and SHALL expose for each one: identifier, agent type, task description, model, depth, spawning agent identifier, start time, state, and observed activity volume.

A sub-agent's state SHALL be one of four values: **running**, **completed**, **interrupted** (when metadata or parent signals indicate user interruption), and **unknown**.

In Claude Code, metadata records completion only **after** the agent finishes: while it is running, the completion field does not exist, so the absence of that field SHALL be read as **running**, not as an indeterminate state. The liveness signal SHALL be the more recent of the last write timestamp on its transcript and the last write timestamp on its metadata.

In Antigravity CLI, each sub-agent's state SHALL be derived from the turn state of its own transcript, explicit cancellation/termination signals (`manage_subagents` with `kill`/`kill_all` or a cancelled step), and the transcript's modification time:
- a sub-agent with a closed turn (completed `PLANNER_RESPONSE` without `tool_calls` and no subsequent stimulus) SHALL appear as **completed**;
- a sub-agent with an open turn and a liveness signal within the staleness threshold SHALL appear as **running**;
- a resumed sub-agent (for example after `send_message` opens a new step in its transcript) SHALL return to **running**;
- an interrupted sub-agent SHALL appear as **interrupted**.

An agent without a completion record whose liveness signal is older than the **staleness threshold** SHALL transition to **unknown**, so that an agent that died without recording completion does not remain active indefinitely. The staleness threshold SHALL be configurable and SHALL default to five minutes.

The system SHALL NOT treat the unknown state as "running".

The spawning agent identifier SHALL come from metadata when present and, in its absence, from correlating the tool call that created the agent with the transcript in which that call appears; an agent whose call appears in the main transcript SHALL have the main session as its parent.

Sub-agents that appear during observation SHALL show up without restarting the observer, at any depth.

#### Scenario: New sub-agent during the session

- **WHEN** the observed session spawns a sub-agent
- **THEN** within one second the sub-agent appears in session state, with type, description, and model, in the "running" state

#### Scenario: Sub-agent completes

- **WHEN** the sub-agent finishes
- **THEN** its state transitions to "completed" and its activity volume stops growing

#### Scenario: Metadata not yet written

- **WHEN** a sub-agent's transcript already exists but its metadata does not yet
- **THEN** the sub-agent appears with its identifier and "running" state, with still-unknown fields marked as missing, and is populated once metadata appears

#### Scenario: Sub-agent of a sub-agent

- **WHEN** a sub-agent spawns another sub-agent
- **THEN** the new agent is exposed with greater depth and with the spawning agent's identifier, not the main session's

#### Scenario: Antigravity sub-agent with nesting and resumption

- **WHEN** an Antigravity CLI session spawns a sub-agent via `invoke_subagent`, it finishes its turn, and later receives a new message that reopens its transcript
- **THEN** the sub-agent transitions from "running" to "completed" when closing its turn and back to "running" when resumed, preserving its true parentage in the tree

#### Scenario: Interrupted by the user

- **WHEN** the sub-agent's metadata (or a `manage_subagents` `kill`/`kill_all` call in Antigravity CLI) indicates it was interrupted
- **THEN** the exposed state is "interrupted", distinct from "completed"

#### Scenario: Agent still running

- **WHEN** the sub-agent has no completion record and its liveness signal is within the staleness threshold
- **THEN** the exposed state is "running", and the agent is counted as active

#### Scenario: Agent with no liveness signal

- **WHEN** the sub-agent has no completion record and its liveness signal is older than the staleness threshold
- **THEN** the exposed state is "unknown", and the agent is not counted as running

#### Scenario: Resumed agent

- **WHEN** a previously completed sub-agent's metadata is rewritten without the completion record and its transcript has not been written to for longer than the staleness threshold, but the metadata rewrite is within that threshold
- **THEN** the exposed state is "running", and the agent is counted as active

### Requirement: Derived session state

From the event stream, the system SHALL maintain a queryable session state containing at minimum: session identifier, working directory, git branch when present, model and effort level of the most recent turn, advisor model when present, whether the session is busy or idle, accumulated token totals, sub-agent counts by state, parent-child relationships between agents, and the most recent log entries.

The session SHALL be considered busy while a turn is in progress, and SHALL cease to be busy when a turn end is observed. The mere absence of events SHALL NOT make the session idle within the staleness threshold.

An agent whose metadata stops recording completion after having previously recorded it SHALL return to the running state: this is how a resumed agent appears.

The system SHALL expose parentage so that agents can be traversed as a tree rooted at the main session, at any depth, and so that finished ancestors still on the path to a running agent can be identified.

The system SHALL NOT present as progress any number that Claude Code does not provide; metrics derived by the observer itself SHALL be identified as activity, not progress.

#### Scenario: Turn in progress

- **WHEN** the last event is a user prompt, an assistant turn, or a tool use without a matching result
- **THEN** the session state is "busy"

#### Scenario: Silence is not idleness

- **WHEN** a turn is in progress and no recognizable event is written for a long interval shorter than the staleness threshold
- **THEN** the session state remains "busy", because between prompt and response Claude Code may go minutes without writing anything the observer recognizes

#### Scenario: Idle session

- **WHEN** a turn end is observed
- **THEN** the session state is "idle"

#### Scenario: Session that never recorded a turn end

- **WHEN** a turn is in progress and the transcript has not been written to for longer than the staleness threshold
- **THEN** the session state is "idle", as a safeguard for a session that ended without recording a turn end

#### Scenario: Progress unavailable

- **WHEN** a consumer asks for a sub-agent's progress
- **THEN** state exposes only activity volume and elapsed time, and no completion fraction

#### Scenario: Traversable tree

- **WHEN** the session has agents across three levels of depth
- **THEN** state allows retrieving each agent's children and reaching any of them from the main session

#### Scenario: Unknown parent

- **WHEN** it is not possible to determine who spawned an agent
- **THEN** it is exposed as a child of the main session, and the unknown parentage is flagged rather than fabricated

#### Scenario: Path to a live agent

- **WHEN** a running agent has already-finished ancestors
- **THEN** state allows identifying those ancestors as pass-through nodes, distinguishing them from running agents

### Requirement: Side-effect-free observation

The system SHALL open all session files read-only, SHALL NOT create, modify, move, or remove any file under the Claude Code data directory or under the Antigravity CLI data directory (including never creating SQLite `-wal`/`-shm` files), and SHALL NOT perform any network access.

#### Scenario: Data directory untouched

- **WHEN** the observer runs throughout an entire session
- **THEN** no file under the Claude Code data directory is created, modified, or removed by the observer

#### Scenario: Unreadable transcript

- **WHEN** the target transcript cannot be read due to missing permissions
- **THEN** the observer reports the error in readable form and exits with a non-zero exit code, without attempting to change permissions

#### Scenario: No writes under the Antigravity CLI directory

- **WHEN** the observer follows a static copy of an Antigravity CLI directory containing `history.jsonl`, `brain/`, and `conversation_summaries.db`
- **THEN** at the end of observation the file tree, file sizes, and modification timestamps remain identical, with no auxiliary files created
