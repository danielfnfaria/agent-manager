## ADDED Requirements

### Requirement: Declared and configurable frame rate

The interface SHALL have a **declared frame rate**, in frames per second, with an **explicit default of 4 frames per second**, and that value SHALL be user-configurable. The rate SHALL NOT be a hidden constant: the active value and the default SHALL be documented wherever the user consults options.

The frame rate SHALL cap the maximum animation pace — that is, the motion indicating execution. It SHALL NOT limit the latency with which a state change reaches the screen: an observed change SHALL be drawn without waiting for the next animation frame.

Animation SHALL run whenever there is **work to show**: the session is busy **or** at least one agent is running. The session's state SHALL NOT stop a live agent's animation — whoever is working moves on screen, whether the session or an agent.

The interface SHALL NOT redraw when nothing has changed and nothing is animating. A region SHALL only be redrawn when the displayed state changed, when the terminal was resized, or when an ongoing animation requests a new frame. As an observable consequence, an idle panel with no new events SHALL cost near-zero CPU, and the cost while busy SHALL scale with the frame rate and with what changes on screen, not with screen size.

An invalid frame rate value (non-numeric, zero, negative, or out of accepted range) SHALL be ignored, SHALL cause the interface to fall back to the default, and SHALL be communicated in the interface itself in one legible line, without impeding observation.

#### Scenario: Busy session animates at declared rate

- **WHEN** the session is busy and the active frame rate is N frames per second
- **THEN** the motion indicator on the root node and running nodes advances, and the number of animation frames drawn per second does not exceed N

#### Scenario: Idle session with running agents

- **WHEN** the session is not busy and at least one agent is running
- **THEN** the motion indicator on running nodes advances at the declared rate, and the panel redraws even though the session is idle

#### Scenario: Idle session with no running agents does not redraw

- **WHEN** the session is idle, no agent is running, the indicator is static, and neither a new event arrives nor the terminal is resized
- **THEN** the interface redraws no region, and the measured CPU cost of the stationary panel stays near zero

#### Scenario: State change while session is idle

- **WHEN** the session is idle and a new event is read, or an agent changes state
- **THEN** the affected region is drawn within one second, even though no animation is running

#### Scenario: Non-default frame rate

- **WHEN** the user configures a valid frame rate different from the default and observes a busy session
- **THEN** animation advances at the configured rate, and the default rate no longer applies

#### Scenario: Unconfigured frame rate

- **WHEN** the user has not configured a frame rate
- **THEN** the interface uses the default of 4 frames per second and displays no warning

#### Scenario: Invalid frame rate value

- **WHEN** configuration supplies an invalid frame rate, such as text, zero, or a negative number
- **THEN** observation continues normally at the default rate, and the interface displays a line explaining that the value was ignored

### Requirement: Own-observer cost indicator

The interface SHALL continuously display the **CPU cost of the observer process itself**, as a percentage of **one core**, measured as CPU time consumed by the process divided by elapsed wall-clock time, so values from different runs are comparable. The indicator SHALL sit in the title bar and SHALL update while the panel stays open, at a declared interval.

The measurement SHALL be obtained by the process itself, without depending on any external tool installed by the user.

The indicator SHALL be identified in compact text (`cpu N.N%`), without repeating the word "observer" or the unit in the bar, provided that the **nature and unit** of the measurement — CPU cost **of the observer itself**, as a percentage of **one core** — are declared in command-line help (`--help`). The indicator SHALL NOT be presented as task, agent, or session progress: it SHALL NOT use a bar, gauge, or completion percentage, and SHALL NOT be confusable with a progress number that Claude Code does not provide.

When the measurement cannot be obtained, the indicator SHALL show the value as **unknown**, and SHALL NOT display zero or keep a stale value as if it were current.

#### Scenario: Value appears and updates

- **WHEN** the panel is open observing a session
- **THEN** the title bar displays the observer's CPU cost as a percentage of one core, and the value is recomputed at the declared interval while the panel remains open

#### Scenario: Value reflects load

- **WHEN** the panel transitions from an idle session with no events to a busy session with many agents
- **THEN** the displayed value tracks the change in cost on the next update

#### Scenario: Not task progress

- **WHEN** the indicator is displayed alongside the session node and agent nodes
- **THEN** it appears labeled in compact text (`cpu N.N%`), with no bar or gauge, and no node displays this value as work progress

#### Scenario: Measurement unavailable

- **WHEN** the operating system does not allow reading the process's CPU usage
- **THEN** the indicator displays the value as unknown, never as zero, and the rest of the interface continues updating normally

## MODIFIED Requirements

### Requirement: Active agents tree

The graph region SHALL display the **running** agents of the observed session as a horizontally arranged tree: the main session in the leftmost column, and each level of delegation in a column to its right, linked by visible connectors.

The displayed depth SHALL be the actual depth: an agent spawned by another agent SHALL appear in the column after the agent that spawned it, and so on, with no fixed limit on levels.

Each node in the tree SHALL be compact, with at most two content lines, and SHALL display:

1. in the border title itself, the agent name accompanied by a square in the model family's color and the model name in text;
2. as content, the task description, abbreviated to fit, accompanied by a running indicator.

The node SHALL NOT display an activity gauge, percentage, progress bar, or any other number that Claude Code does not provide.

When space cannot fit all running agents, the system SHALL reduce the information on each node in priority order — first the agent name and model in the title, then whatever else is needed — until only the abbreviated description remains. Reduction SHALL be decided by actually placing each candidate stage and counting the agents each hides, and SHALL NOT be decided by estimating space. Once that is exhausted, the system SHALL reduce each agent to a **mark in the model family's color**, with no box and no text, preserving the tree's links. Only after this final step SHALL the system stop displaying agents. Node width SHALL shrink along with the screen.

At that final step, the tree communicates structure and count rather than identity: each agent's identification remains available in the log, and counts by state remain in the footer. This is the only situation where color lacks a textual equivalent on the node itself, and it exists to fit more agents on screen instead of hiding them.

The system SHALL NOT leave enough free space for one more node while any running agent is not displayed.

An agent that is no longer running SHALL leave the tree; its record remains in the log and in the footer count.

An already-closed agent that is still on the path to a running descendant SHALL be displayed as a pass-through node, visually distinct from an active node, so no branch appears detached.

The root node SHALL use the **same motion indicator** as running nodes while the session is busy, and a static indicator when it is idle: whoever is working moves on screen, whether the session or an agent.

#### Scenario: Three-level delegation

- **WHEN** the session has a running sub-agent that in turn spawned another running sub-agent
- **THEN** the tree shows three columns — main session, sub-agent, and sub-sub-agent — with connectors linking each node to the one that spawned it

#### Scenario: Agent completes during observation

- **WHEN** an agent that was in the tree finishes
- **THEN** it disappears from the tree within one second, and the completed count in the footer increases

#### Scenario: Closed ancestor with live descendant

- **WHEN** an agent finishes while one of its descendants continues running
- **THEN** the ancestor remains drawn as a pass-through node, distinct from an active node, and the descendant remains linked to the main session through the tree

#### Scenario: No running agents

- **WHEN** no sub-agent is running
- **THEN** the tree shows only the main session and an explicit empty state, and the remaining regions stay visible

#### Scenario: More active agents than fit

- **WHEN** the number of running agents exceeds the available area
- **THEN** the levels closest to the main session are displayed along with an indicator of how many active agents are not being shown

#### Scenario: Agent state is not binary

- **WHEN** an agent is interrupted, or its state cannot be determined
- **THEN** the node shows that state in text, distinct from "running" and "completed", and is not treated as active for remaining in the tree

#### Scenario: Compact node

- **WHEN** a running agent is displayed with sufficient space
- **THEN** the node shows, in the border title, the agent name with the model-color square and the model name in text, and as content, the abbreviated description with the running indicator, and nothing else

#### Scenario: Many agents on screen

- **WHEN** the number of running agents does not fit with full nodes
- **THEN** nodes drop the agent name and model from the title, and then whatever else is necessary, until only the abbreviated description remains — and only then is the hidden-agents indicator used

#### Scenario: Connector pointing to node

- **WHEN** a node is linked to the one that spawned it
- **THEN** the connector ends in a highlighted arrow, aligned to the vertical center of the target node

### Requirement: Theme applied to interface

The interface SHALL obtain all its colors from the theme resolved from configuration, and SHALL NOT depend on hardcoded colors.

The **sole exception** SHALL be the outer frame color when a session color is in effect, per "Frame color according to session color": in that case the color comes from the observed session or the panel console and overrides the theme's color. Without a session color, the frame falls back to the theme.

Changing the terminal theme or configuration SHALL be reflected in the panel without code changes.

A warning about a theme configuration problem SHALL appear in the interface itself, in one legible line, without impeding observation.

With no theme configured, the interface SHALL inherit foreground and background from the terminal in all regions, **with one exception**: the title bar and status bar SHALL receive their own background so their labels stand out from the panel body. That background SHALL be a **named ANSI** color, never indexed or RGB, so it still comes from the user's palette; and text over it SHALL use a light ANSI color, never the reset color, because the reset color is dark on light-background terminals and text would vanish. No other region SHALL impose a background.

#### Scenario: Panel follows terminal

- **WHEN** the user has not configured any theme
- **THEN** the panel is drawn with the terminal's colors, and no region imposes its own background other than the title bar and status bar

#### Scenario: Title and status bars legible in light and dark terminals

- **WHEN** the user has not configured any theme and observes the panel
- **THEN** the title bar and status bar appear with a named ANSI background and light ANSI text, legible in both light-background and dark-background terminals, while the rest of the panel keeps the terminal background

#### Scenario: User theme in effect

- **WHEN** a valid active theme is configured
- **THEN** that theme's colors appear consistently across the graph, log, and legend

#### Scenario: Session color overrides theme color

- **WHEN** a session color is in effect and the theme declares a different frame color
- **THEN** the frame uses the session color, while all other colors continue coming from the theme

#### Scenario: Problematic configuration

- **WHEN** theme configuration could not be applied
- **THEN** the panel continues observing the session using the terminal theme and displays a line explaining the problem
