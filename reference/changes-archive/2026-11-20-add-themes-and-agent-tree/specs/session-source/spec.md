## MODIFIED Requirements

### Requirement: Sub-agents as observable nodes

The system SHALL detect sub-agents of the observed session from sub-agent transcripts and their accompanying metadata, and SHALL expose for each: identifier, agent type, task description, model, depth, identifier of the spawning agent, start timestamp, status, and observed activity volume.

A sub-agent's status SHALL be one of four values: **running**, **completed**, **stopped** (when metadata indicates user interruption), and **unknown**.

Claude Code metadata only records completion **after** the agent finishes: while it runs, the completion field does not exist. Therefore, the absence of that field SHALL be read as **running**, not as an indeterminate state.

An agent without a completion record whose transcript has not been written to for longer than the **staleness interval** SHALL transition to **unknown**, so an agent that died without recording completion does not stay active indefinitely. The staleness interval SHALL be configurable and SHALL default to five minutes.

The system SHALL NOT treat the unknown status as "running".

The identifier of the spawning agent SHALL come from metadata when present, and otherwise by correlating the tool call that created the agent with the transcript in which that call appears; an agent whose call appears in the main transcript SHALL have the main session as its parent.

Sub-agents that appear during observation SHALL show up without restarting the observer, at any depth.

#### Scenario: New sub-agent during the session

- **WHEN** the observed session spawns a sub-agent
- **THEN** within one second the sub-agent appears in the session state, with type, description, and model, in the "running" state

#### Scenario: Sub-agent completes

- **WHEN** the sub-agent finishes
- **THEN** its status transitions to "completed" and its activity volume stops growing

#### Scenario: Metadata not yet written

- **WHEN** a sub-agent transcript already exists but its metadata does not yet
- **THEN** the sub-agent appears with its identifier and "running" status, with still-unknown fields marked as absent, and is completed once the metadata appears

#### Scenario: Sub-agent of a sub-agent

- **WHEN** a sub-agent spawns another sub-agent
- **THEN** the new agent is exposed with greater depth and with the identifier of the agent that spawned it, not the main session

#### Scenario: Stopped by user

- **WHEN** the sub-agent's metadata indicates it was stopped by the user
- **THEN** the exposed status is "stopped", distinct from "completed"

#### Scenario: Agent still running

- **WHEN** the sub-agent's metadata does not record completion and its transcript received a write within the staleness interval
- **THEN** the exposed status is "running", and the agent is counted as active

#### Scenario: Agent with no heartbeat

- **WHEN** the sub-agent's metadata does not record completion and its transcript has received no writes for longer than the staleness interval
- **THEN** the exposed status is "unknown", and the agent is not counted as running

### Requirement: Derived session state

From the event stream, the system SHALL maintain a queryable session state containing at a minimum: session identifier, working directory, git branch when present, model and effort level of the latest turn, advisor model when present, whether the session is busy or idle, accumulated token totals, sub-agent counts by status, parentage relationships among agents, and the most recent log entries.

The session SHALL be considered busy while a turn is in progress, and SHALL stop being busy when a turn end is observed. Absence of events alone SHALL NOT make the session idle within the staleness interval.

An agent whose metadata stops recording completion after previously recording it SHALL return to the running state: this is how a resumed agent presents itself.

The system SHALL expose parentage so that agents can be traversed as a tree rooted at the main session, at any depth, and so that finished ancestors still on the path to a running agent can be identified.

The system SHALL NOT present as progress any number that Claude Code does not provide; metrics derived by the observer itself SHALL be identified as activity, not progress.

#### Scenario: Turn in progress

- **WHEN** the last event is a user prompt, an assistant turn, or a tool use without a corresponding result
- **THEN** the session state is "busy"

#### Scenario: Silence is not idleness

- **WHEN** a turn is in progress and no recognizable event is written for a long interval shorter than the staleness interval
- **THEN** the session state stays "busy", because between prompt and response Claude Code may spend minutes without writing anything the observer recognizes

#### Scenario: Idle session

- **WHEN** a turn end is observed
- **THEN** the session state is "idle"

#### Scenario: Session that never recorded a turn end

- **WHEN** a turn is in progress and the transcript receives no writes for longer than the staleness interval
- **THEN** the session state becomes "idle", as a safeguard for sessions that exited without recording a turn end

#### Scenario: Progress unavailable

- **WHEN** a consumer asks for a sub-agent's progress
- **THEN** the state exposes only activity volume and elapsed time, and no completion fraction

#### Scenario: Traversable tree

- **WHEN** the session has agents across three levels of depth
- **THEN** the state allows retrieving the children of each agent and reaching any of them from the main session

#### Scenario: Unknown parent

- **WHEN** it is not possible to determine who spawned an agent
- **THEN** it is exposed as a child of the main session, and the unknown parentage is flagged rather than fabricated

#### Scenario: Path to a live agent

- **WHEN** a running agent has already-finished ancestors
- **THEN** the state allows identifying those ancestors as a path, distinguishing them from running agents
