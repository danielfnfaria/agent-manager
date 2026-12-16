## ADDED Requirements

### Requirement: Active agent tree

The graph region SHALL present the **running** agents of the observed session as a horizontally arranged tree: the main session in the leftmost column, and each delegation level in a column to its right, connected by visible connectors.

The displayed depth SHALL be the real depth: an agent spawned by another agent SHALL appear in the column following the agent that spawned it, and so on, with no fixed level limit.

Each tree node SHALL be compact, with at most two lines of content:

1. the task description, abbreviated to fit, accompanied by a running indicator;
2. the agent name, accompanied by a square colored according to the model family.

The node SHALL NOT display an activity meter, percentage, progress bar, or any other number that Claude Code does not provide.

When space cannot fit all running agents, the system SHALL reduce each node's information in priority order — first the agent-name line, then whatever else is necessary — until only the abbreviated description remains. Once that is exhausted, the system SHALL reduce each agent to a **marker in the color of its model family**, without a box or text, preserving tree links. Only after that final step SHALL the system omit agents. Node width SHALL shrink along with the screen.

At that final degradation step the tree communicates structure and quantity rather than identity: each agent's identification remains available in the log, and status counts remain in the footer. This is the only situation where color lacks a text equivalent on the node itself, and it exists to fit more agents on screen rather than hiding them.

The system SHALL NOT leave enough free space for another node while any running agent is omitted.

An agent that is no longer running SHALL leave the tree; its record remains in the log and in the footer count.

An already-finished agent that still forms a path to a running descendant SHALL be displayed as a pass-through node, visually distinct from an active node, so that no branch appears disconnected.

The root node SHALL use the **same motion indicator** as running nodes while the session is busy, and a static indicator when idle: whoever is working animates on screen, whether the session or an agent.

#### Scenario: Three-level delegation

- **WHEN** the session has a running sub-agent that has in turn spawned another running sub-agent
- **THEN** the tree displays three columns — main session, the sub-agent, and the sub-sub-agent — with connectors linking each node to the one that spawned it

#### Scenario: Agent completes during observation

- **WHEN** an agent currently in the tree finishes
- **THEN** it disappears from the tree within one second, and the completed count in the footer increases

#### Scenario: Finished ancestor with live descendant

- **WHEN** an agent finishes while one of its descendants continues running
- **THEN** the ancestor remains rendered as a pass-through node, distinct from an active node, and the descendant stays connected to the main session through the tree

#### Scenario: No running agents

- **WHEN** no sub-agent is running
- **THEN** the tree displays only the main session and an explicit empty state, and the remaining regions stay visible

#### Scenario: More active agents than fit

- **WHEN** the number of running agents exceeds the available area
- **THEN** the levels closest to the main session are displayed along with an indicator of how many active agents are not being shown

#### Scenario: Agent status is not binary

- **WHEN** an agent is stopped, or its status cannot be determined
- **THEN** the node shows that status in text, distinct from "running" and "completed", and is not treated as active for remaining in the tree

#### Scenario: Compact node

- **WHEN** a running agent is displayed with sufficient space
- **THEN** the node shows the abbreviated description with the running indicator and, below it, the agent name with the model-colored square, and nothing else

#### Scenario: Many agents on screen

- **WHEN** the number of running agents does not fit with full nodes
- **THEN** nodes drop the agent-name line, and then whatever else is necessary, until only the abbreviated description remains — and only then is the omitted-agents indicator used

#### Scenario: Connector pointing into the node

- **WHEN** a node is linked to the one that spawned it
- **THEN** the connector ends in a highlighted arrowhead aligned to the vertical center of the target node

### Requirement: Theme applied to the interface

The interface SHALL obtain all of its colors from the theme resolved by configuration, and SHALL NOT rely on hardcoded colors.

Changing the terminal theme or configuration SHALL be reflected in the dashboard without code changes.

A warning about a theme configuration problem SHALL appear in the interface itself, on a readable line, without interrupting observation.

#### Scenario: Dashboard follows the terminal

- **WHEN** the user has not configured any theme
- **THEN** the dashboard is rendered using the terminal's colors, including the background

#### Scenario: User theme active

- **WHEN** a valid active theme is present in configuration
- **THEN** that theme's colors appear in the graph, log, and legend, consistently across all three regions

#### Scenario: Broken configuration

- **WHEN** the theme configuration could not be applied
- **THEN** the dashboard continues observing the session using the terminal theme, and displays a line explaining the problem

### Requirement: Footer with status bar

The footer SHALL display a status bar with, at a minimum: the count of running agents, the count of completed agents, the session status, and accumulated token totals, separated from the log panel by a horizontal rule.

The footer SHALL NOT display the command line of the observed session.

The interface SHALL NOT offer a prompt input field or any way to send commands to the observed session.

#### Scenario: User types on screen

- **WHEN** the user types text that does not match a keybinding
- **THEN** nothing is sent to the observed session and no input field appears

#### Scenario: Aggregate state visible

- **WHEN** sub-agents are running
- **THEN** the status bar shows how many are running and how many have completed, and indicates that the session is busy

#### Scenario: Completed agents remain counted

- **WHEN** all sub-agents have finished and left the tree
- **THEN** the status bar continues showing how many completed, and the tree shows only the main session

## MODIFIED Requirements

### Requirement: Event log panel

The log SHALL display the most recent entries in chronological order, each with a timestamp, actor, and a one-line event summary, with auto-scroll to the newest entry.

The log SHALL include events observed in **sub-agent** transcripts, not only the main session, identifying the agent as the entry's actor. That is where a sub-agent's work remains visible now that tree nodes are compact.

The log SHALL truncate prompt contents and tool results to a one-line summary, and SHALL NOT display the full body of a result.

The log SHALL be capped at a maximum number of in-memory entries, discarding the oldest ones.

#### Scenario: New event

- **WHEN** a new event is read from the transcript
- **THEN** it appears at the end of the log within one second, with timestamp, model-colored actor, and one-line summary

#### Scenario: Large tool result

- **WHEN** a tool result has many lines
- **THEN** the log shows only a one-line summary, indicating the omitted size

#### Scenario: Sub-agent activity

- **WHEN** a running sub-agent invokes a tool
- **THEN** the log receives an entry with that agent as the actor and a one-line summary of what it did

### Requirement: Screen composition

The interface SHALL occupy the entire terminal screen and SHALL present, from top to bottom, the following regions: a title bar identifying the session; a color legend; a graph region with the active agent tree rooted at the main session; an event log panel; and a footer with the status bar.

#### Scenario: Active session with sub-agents

- **WHEN** the observed session is active and has running sub-agents
- **THEN** all regions are visible simultaneously, with no scrolling required to see the tree root, active agents, and status bar

#### Scenario: Session without sub-agents

- **WHEN** the session has no running sub-agents
- **THEN** the graph region displays the main session with an explicit empty state and the remaining regions stay visible

### Requirement: Role colors

The interface SHALL assign a color to each node based on the model family it uses, consistently across the graph, log, and legend, and the legend SHALL declare the meaning of each color in use. Colors SHALL come from the resolved theme rather than hardcoded constants.

Information conveyed by color SHALL also be available in text, for users who do not distinguish colors or use a monochrome terminal.

#### Scenario: Legend matches the graph

- **WHEN** the session uses more than one model family
- **THEN** the legend lists each family present with the same color used in the corresponding nodes and log entries

#### Scenario: Colorless terminal

- **WHEN** the terminal does not support color or color is disabled
- **THEN** model and status remain legible in text, without loss of information

#### Scenario: Theme change

- **WHEN** the active theme changes and the session is observed again
- **THEN** the color of each family updates accordingly, and the legend continues matching what is rendered

### Requirement: Small terminal behavior

The interface SHALL remain readable in narrow or short terminals, reducing regions in priority order rather than arbitrarily clipping content, and SHALL respond to resizing without restarting.

The agent tree SHALL take priority over the log when competing for vertical space: the log SHALL shrink down to a floor of **four lines** before the tree loses space, and the tree SHALL NOT be hidden due to lack of height.

#### Scenario: Contested height

- **WHEN** the tree needs more height than remains on screen
- **THEN** the log shrinks down to four lines and the tree takes the rest, rather than collapsing the tree

#### Scenario: Tree taller than the entire screen

- **WHEN** even with the log at its four-line floor the tree does not fit
- **THEN** the tree shows what fits and indicates how many active agents are not being displayed, remaining visible

#### Scenario: Narrow terminal

- **WHEN** the terminal width drops below what is needed for all columns of the tree
- **THEN** the tree remains visible with the columns closest to the root and an indicator of how many active agents were omitted

#### Scenario: Resizing

- **WHEN** the terminal is resized during observation
- **THEN** the layout reorganizes without losing session state or log contents, and the tree redraws at the new width

## REMOVED Requirements

### Requirement: Sub-agent lane

**Reason**: Replaced by "Active agent tree". The lane was flat — displaying agents of any depth as siblings — and also listed completed ones, which in a real session pushed the single running agent out of the visible area.

**Migration**: Each card's core data (description, type, model, status) and the rule against presenting percentage progress continue to apply as requirements for tree nodes. "Running first" prioritization is no longer needed because only active agents are shown.

### Requirement: Footer with command line and status

**Reason**: The command line was **reconstructed**, not observed — the transcript does not record `argv`, so it showed `claude --model <model> --advisor <advisor>` deduced from available fields and marked `(reconstructed)`. It consumed a full footer line only to repeat what the main session node already shows: model and advisor.

**Migration**: The status bar remains under the "Footer with status bar" requirement, with the rule separating it from the log. Model, effort, and advisor remain visible on the tree's root node.
