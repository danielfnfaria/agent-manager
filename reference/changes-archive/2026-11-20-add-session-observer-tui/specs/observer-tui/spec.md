## Purpose

Displays the live state of a Claude Code session in the terminal: the main session node, running sub-agents, event log, and status bar, in a dense dashboard readable at a glance that does not accept prompt input.

## ADDED Requirements

### Requirement: Screen composition

The interface SHALL occupy the entire terminal screen and SHALL present, from top to bottom, the following regions: a title bar identifying the session; a color legend; a graph region with the main session node and the sub-agent lane; an event log panel; and a footer with the session command line and the status bar.

#### Scenario: Active session with sub-agents

- **WHEN** the observed session is active and has sub-agents
- **THEN** all regions are visible simultaneously, with no scrolling required to see the main node, the sub-agent lane, and the status bar

#### Scenario: Session without sub-agents

- **WHEN** the session has no sub-agents
- **THEN** the sub-agent lane displays an explicit empty state and the remaining regions stay visible

### Requirement: Main session node

The main session node SHALL display the model of the most recent turn, the effort level, the advisor model when present, and whether the session is busy or idle.

A missing piece of data in the state SHALL be displayed as unknown, and never replaced with a default value that makes it look known.

#### Scenario: Turn with effort and advisor

- **WHEN** the most recent turn declares a model, effort level, and advisor model
- **THEN** the main node shows all three, with the effort level also represented graphically

#### Scenario: Missing advisor

- **WHEN** the session does not use an advisor model
- **THEN** the main node omits the advisor instead of showing an empty or fabricated value

### Requirement: Sub-agent lane

Each sub-agent SHALL be presented as a card with the task description, agent type, model, an activity meter, and status (running or completed), and SHALL be visually connected to the main session node.

The meter SHALL be labeled as activity and SHALL NOT be presented as a completion percentage.

When there are more sub-agents than fit in the region, the interface SHALL show running ones first and indicate how many were omitted.

#### Scenario: Running sub-agent

- **WHEN** a sub-agent is running
- **THEN** the card marks it as running, with a visual motion indicator, and the activity meter grows as the agent works

#### Scenario: Completed sub-agent

- **WHEN** a sub-agent finishes
- **THEN** the card transitions to the completed state, visually distinct from a running agent

#### Scenario: More sub-agents than fit

- **WHEN** the number of sub-agents exceeds the available area
- **THEN** running ones are displayed along with an indicator of how many sub-agents are not being shown

### Requirement: Role colors

The interface SHALL assign a color to each node based on the model family it uses, consistently across the graph, log, and legend, and the legend SHALL declare the meaning of each color in use.

Information conveyed by color SHALL also be available in text, for users who do not distinguish colors or use a monochrome terminal.

#### Scenario: Legend matches the graph

- **WHEN** the session uses more than one model family
- **THEN** the legend lists each family present with the same color used in the corresponding cards and log entries

#### Scenario: Colorless terminal

- **WHEN** the terminal does not support color or color is disabled
- **THEN** model and status remain legible in text, without loss of information

### Requirement: Event log panel

The log SHALL display the most recent entries in chronological order, each with a timestamp, actor, and a one-line event summary, with auto-scroll to the newest entry.

The log SHALL truncate prompt contents and tool results to a one-line summary, and SHALL NOT display the full body of a result.

The log SHALL be capped at a maximum number of in-memory entries, discarding the oldest ones.

#### Scenario: New event

- **WHEN** a new event is read from the transcript
- **THEN** it appears at the end of the log within one second, with timestamp, model-colored actor, and one-line summary

#### Scenario: Large tool result

- **WHEN** a tool result has many lines
- **THEN** the log shows only a one-line summary, indicating the omitted size

### Requirement: Footer with command line and status

The footer SHALL display the working directory and the command line that started the observed session, as non-editable text, and a status bar with at least: the count of completed sub-agents over total, the session status, and accumulated token totals.

The interface SHALL NOT offer a prompt input field or any way to send commands to the observed session.

#### Scenario: User types on screen

- **WHEN** the user types text that does not match a keybinding
- **THEN** nothing is sent to the observed session and no input field appears

#### Scenario: Aggregate state visible

- **WHEN** sub-agents are running
- **THEN** the status bar shows how many have completed over the total and indicates that the session is busy

### Requirement: Keyboard shortcuts

The interface SHALL provide, at a minimum, shortcuts to quit the observer, pause and resume log auto-scroll, and toggle a help view listing the shortcuts.

#### Scenario: Quit

- **WHEN** the user triggers the quit shortcut
- **THEN** the observer restores the terminal to its previous state and exits with exit code zero

#### Scenario: Paused scrolling

- **WHEN** the user pauses auto-scroll
- **THEN** new entries continue to be accumulated, the reading position does not move, and the interface indicates that scrolling is paused

### Requirement: Small terminal behavior

The interface SHALL remain readable in narrow or short terminals, reducing regions in priority order rather than arbitrarily clipping content, and SHALL respond to resizing without restarting.

#### Scenario: Narrow terminal

- **WHEN** the terminal width drops below the minimum for the full layout
- **THEN** the interface switches to a reduced layout that preserves the log and status bar, informing the user that the graph was collapsed

#### Scenario: Resizing

- **WHEN** the terminal is resized during observation
- **THEN** the layout reorganizes without losing session state or log contents

### Requirement: Visible errors without crashing

Read failures, unrecognized lines, and loss of the watched file SHALL be communicated inside the interface itself, without crashing the application or polluting the screen with stack traces.

#### Scenario: Watched file disappears

- **WHEN** the watched transcript is deleted during observation
- **THEN** the interface indicates that the session is no longer available, preserves the last displayed state, and continues responding to keybindings

#### Scenario: Unrecognized lines

- **WHEN** the observer encounters lines it cannot interpret
- **THEN** the status bar displays a counter of those lines without interrupting updates to the other regions
