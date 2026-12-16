## Purpose

Discovers which Claude Code session to observe, reads the transcripts of that session and its sub-agents as they are written, and exposes a stable event stream plus derived session state, isolating the rest of the system from the internal, unstable format of those files.

## ADDED Requirements

### Requirement: Target session discovery

At startup, the system SHALL resolve exactly one session transcript to observe, from — in order of precedence — an explicit file path, an explicit session identifier, an explicit project directory, or the current working directory.

When resolving from the current working directory or a project directory, the system SHALL apply the same naming convention Claude Code uses to derive the project directory from the path, and SHALL choose the most recently modified session.

#### Scenario: Resolve from current working directory

- **WHEN** the user starts the observer without arguments inside a directory that has recorded sessions
- **THEN** the observer follows the most recently modified session for that project and displays which session it chose

#### Scenario: Explicit session identifier

- **WHEN** the user provides a session identifier
- **THEN** the observer follows that exact session, even if it is neither the most recent nor from the current directory

#### Scenario: No session found

- **WHEN** no transcript exists for the resolved target
- **THEN** the observer reports in readable text that there is no session to observe, indicates where it looked, and exits with a non-zero exit code

#### Scenario: Non-existent explicit target

- **WHEN** the user supplies a file, identifier, or directory that does not exist
- **THEN** the observer reports the invalid target and exits with a non-zero exit code, without falling back to another session

### Requirement: Live incremental reading

The system SHALL read the session transcript incrementally, delivering new events as the file grows without re-reading what was already processed.

An incomplete line at the end of the file SHALL be retained and reprocessed once complete, never emitted partially or discarded.

The delay between a line being written and the corresponding event becoming available SHALL be at most one second under normal conditions.

#### Scenario: New lines during the session

- **WHEN** the observed session writes new lines to the transcript
- **THEN** the corresponding events become available within one second, each exactly once

#### Scenario: Half-written line

- **WHEN** the observer reads the file while a line is only partially written
- **THEN** no event is emitted for that line, and the complete event is emitted as soon as the remainder of the line is written

#### Scenario: Truncated or replaced transcript

- **WHEN** the watched file shrinks or is replaced
- **THEN** the observer restarts reading from the beginning and rebuilds state, without freezing or exiting

### Requirement: History loading at startup

When starting against an already running or already finished session, the system SHALL process the existing transcript contents before entering live-tailing mode, so that the displayed state reflects the entire session and not only what happens from that point forward.

#### Scenario: Session already in progress

- **WHEN** the observer is started against a session that already has history
- **THEN** the initial displayed state already contains the sub-agents, statistics, and latest log entries from the history, before any new event arrives

### Requirement: Translation to a stable event vocabulary

The system SHALL translate each recognized transcript line into an event from its own vocabulary, covering at a minimum: session start, user prompt, assistant turn, tool use start, tool result, sub-agent start, sub-agent end, and turn end.

No consumer of the event stream SHALL depend on the raw shape of transcript lines.

#### Scenario: Unknown line type

- **WHEN** the transcript contains a line of a type the observer does not recognize
- **THEN** the line is ignored without error, without interrupting reading, and is counted in an unrecognized-lines counter

#### Scenario: Malformed line

- **WHEN** a transcript line is not valid JSON or lacks expected fields for its type
- **THEN** the observer discards it, continues reading subsequent lines, and records the occurrence

#### Scenario: Missing expected field

- **WHEN** a recognized event lacks an optional field (for example, effort level or advisor model)
- **THEN** the event is emitted with that field marked as absent, and never with a fabricated value

### Requirement: Sub-agents as observable nodes

The system SHALL detect sub-agents of the observed session from sub-agent transcripts and their accompanying metadata, and SHALL expose for each: identifier, agent type, task description, model, depth, start timestamp, status (running or completed), and observed activity volume.

Sub-agents that appear during observation SHALL show up without restarting the observer.

#### Scenario: New sub-agent during the session

- **WHEN** the observed session spawns a sub-agent
- **THEN** within one second the sub-agent appears in the session state, with type, description, and model, in the "running" state

#### Scenario: Sub-agent completes

- **WHEN** the sub-agent finishes
- **THEN** its status transitions to "completed" and its activity volume stops growing

#### Scenario: Metadata not yet written

- **WHEN** a sub-agent transcript already exists but its metadata does not yet
- **THEN** the sub-agent appears with its identifier and "running" status, with still-unknown fields marked as absent, and is completed once the metadata appears

### Requirement: Derived session state

From the event stream, the system SHALL maintain a queryable session state containing at a minimum: session identifier, working directory, git branch when present, model and effort level of the latest turn, advisor model when present, whether the session is busy or idle, accumulated token totals, counts of running and completed sub-agents, and the most recent log entries.

The system SHALL NOT present as progress any number that Claude Code does not provide; metrics derived by the observer itself SHALL be identified as activity, not progress.

#### Scenario: Turn in progress

- **WHEN** the last event is an assistant turn or a tool use without a corresponding result
- **THEN** the session state is "busy"

#### Scenario: Idle session

- **WHEN** the last event is a turn end and no new event arrives within the idle interval
- **THEN** the session state is "idle"

#### Scenario: Progress unavailable

- **WHEN** a consumer asks for a sub-agent's progress
- **THEN** the state exposes only activity volume and elapsed time, and no completion fraction

### Requirement: Side-effect-free observation

The system SHALL open all session files read-only, SHALL NOT create, modify, move, or remove any file under the Claude Code data directory, and SHALL NOT perform any network access.

#### Scenario: Data directory intact

- **WHEN** the observer runs throughout an entire session
- **THEN** no file under the Claude Code data directory is created, modified, or removed by the observer

#### Scenario: Unreadable transcript

- **WHEN** the target transcript cannot be read due to missing permissions
- **THEN** the observer reports the error in readable form and exits with a non-zero exit code, without attempting to change permissions
