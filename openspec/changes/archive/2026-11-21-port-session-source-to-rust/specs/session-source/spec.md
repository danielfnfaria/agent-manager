## MODIFIED Requirements

### Requirement: Sub-agents as observable nodes

The system SHALL detect the observed session's sub-agents from sub-agent transcripts and their accompanying metadata, and SHALL expose for each one: identifier, agent type, task description, model, depth, identifier of the spawning agent, start timestamp, state, and observed activity volume.

A sub-agent's state SHALL be one of four values: **running**, **completed**, **stopped** (when metadata indicates user interruption), and **unknown**.

Claude Code's metadata records completion only **after** the agent finishes: while it is running, the completion field does not exist. Therefore, the absence of that field SHALL be interpreted as the agent **running**, not as an indeterminate state.

A sub-agent's **liveness signal** SHALL be the more recent of the timestamp of the last write to its transcript and the timestamp of the last write to its metadata. Rewriting metadata is itself a liveness signal: Claude Code rewrites metadata without the completion field when resuming an agent, before it writes to its transcript again.

An agent without a completion record whose liveness signal is older than the **staleness interval** SHALL transition to **unknown**, so that an agent that died without recording its end does not remain indefinitely active. The staleness interval SHALL be configurable and SHALL default to five minutes.

The system SHALL NOT treat the unknown state as "running".

The identifier of the spawning agent SHALL come from metadata when present and, in its absence, from correlating the tool call that created the agent with the transcript in which that call appears; an agent whose call appears in the main transcript SHALL have the main session as its parent.

Sub-agents appearing during observation SHALL show up without restarting the observer, at any depth.

#### Scenario: New sub-agent during the session

- **WHEN** the observed session spawns a sub-agent
- **THEN** within one second the sub-agent appears in the session state, with type, description, and model, in the "running" state

#### Scenario: Sub-agent completes

- **WHEN** the sub-agent finishes
- **THEN** its state transitions to "completed" and its activity volume stops growing

#### Scenario: Metadata not yet written

- **WHEN** a sub-agent's transcript already exists but its metadata does not yet exist
- **THEN** the sub-agent appears with its identifier and "running" state, with still-unknown fields marked as missing, and is filled in once the metadata appears

#### Scenario: Sub-agent of sub-agent

- **WHEN** a sub-agent spawns another sub-agent
- **THEN** the new agent is exposed with greater depth and with the identifier of the agent that spawned it, not the main session

#### Scenario: Stopped by user

- **WHEN** the sub-agent's metadata indicates that it was interrupted by the user
- **THEN** the exposed state is "stopped", distinct from "completed"

#### Scenario: Agent still running

- **WHEN** the sub-agent's metadata does not record completion and its liveness signal (the most recent write between transcript and metadata) is within the staleness interval
- **THEN** the exposed state is "running", and the agent is counted as active

#### Scenario: Agent with no liveness signal

- **WHEN** the sub-agent's metadata does not record completion and neither its transcript nor its metadata has received a write for longer than the staleness interval
- **THEN** the exposed state is "unknown", and the agent is not counted as running

#### Scenario: Resumed agent

- **WHEN** the metadata of an already completed sub-agent is rewritten without a completion record and its transcript has not received a write for longer than the staleness interval, while the metadata rewrite is within that interval
- **THEN** the exposed state is "running", and the agent is counted as active
