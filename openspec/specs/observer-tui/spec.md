# observer-tui Specification

## Purpose

Displays the live state of a Claude Code session in the terminal: the main session node, running sub-agents, event log, and status bar, in a dense dashboard that can be read at a glance and does not accept prompt input.

## Requirements

### Requirement: Screen composition

The interface SHALL occupy the full terminal screen and SHALL present, from top to bottom, the following regions: a title bar identifying the session and the observed source (`Claude Code` or `Antigravity`); a color legend; a graph region with the tree of active agents, rooted at the main session; a divider, shaped as a horizontal rule, separating the graph from the log; an event log panel; and a footer with the status bar.

#### Scenario: Active session with sub-agents

- **WHEN** the observed session is active and has running sub-agents
- **THEN** all regions are visible at the same time, with no scrolling required to see the root of the tree, the active agents, and the status bar

#### Scenario: Session without sub-agents

- **WHEN** the session has no running sub-agents
- **THEN** the graph region displays the main session with an explicit empty state and the remaining regions stay visible

#### Scenario: Divider between graph and log

- **WHEN** the interface is drawn
- **THEN** a divider spans the screen width between the graph region and the log panel

#### Scenario: Title bar identifies an Antigravity session

- **WHEN** the dashboard observes an Antigravity CLI session
- **THEN** the title bar identifies the source as `Antigravity` instead of `Claude Code`, and missing fields continue to be handled according to the contract (with no fabricated values)

### Requirement: Main session node

The main session node SHALL display the model of the most recent turn, the effort level, the advisor model when present, and whether the session is busy or idle.

Any piece of data missing from state SHALL be displayed as unknown, and never replaced by a default value that makes it look known.

#### Scenario: Turn with effort and advisor

- **WHEN** the most recent turn declares a model, effort level, and advisor model
- **THEN** the main node displays all three, with the effort level also represented graphically

#### Scenario: Missing advisor

- **WHEN** the session does not use an advisor model
- **THEN** the main node omits the advisor instead of showing an empty or fabricated value

### Requirement: Colors by role

The interface SHALL assign a color to each node according to the model family it uses — covering the Claude families (`opus`, `sonnet`, `haiku`), the Gemini families (`gemini-pro`, `gemini-flash`, `gemini`), and `unknown` — consistently across the graph, log, and legend, and the legend SHALL declare the meaning of each color in use. Colors SHALL come from the resolved theme, not from hardcoded constants.

Information conveyed by color SHALL also be available in text, for users who cannot distinguish colors or use a monochrome terminal.

#### Scenario: Legend matches the graph

- **WHEN** the session uses more than one model family
- **THEN** the legend lists each family present with the same color used on the nodes and corresponding log entries

#### Scenario: Antigravity session with distinct Gemini models

- **WHEN** the main session uses a Pro/Neon-tier Gemini model (such as `gemini-4-neon-high`) and a sub-agent uses a Flash/Hydrogen-tier Gemini model (such as `gemini-4-hydrogen-tiered-high`)
- **THEN** each node receives its family's color (`gemini-pro` and `gemini-flash`), the legend lists exactly those two families with the same colors, and the model names appear abbreviated and readable in text

#### Scenario: Colorless terminal

- **WHEN** the terminal does not support color or color is disabled
- **THEN** model and state remain readable in text, with no loss of information

#### Scenario: Theme change

- **WHEN** the active theme changes and the session is observed again
- **THEN** the color of each family changes accordingly, and the legend continues to match what is drawn

### Requirement: Event log panel

The log SHALL display the most recent entries in chronological order, each with timestamp, actor, and a single-line summary of the event, auto-scrolling to the newest entry.

The log SHALL include events observed in **sub-agent** transcripts, not only those from the main session, identifying the agent as the entry's actor. This is where a sub-agent's work becomes visible, since the tree node is compact.

The log SHALL truncate the contents of prompts and tool results to a single-line summary, and SHALL NOT display the full body of a result.

The log SHALL be bounded to a maximum number of entries in memory, discarding the oldest ones.

#### Scenario: New event

- **WHEN** a new event is read from the transcript
- **THEN** it appears at the bottom of the log within one second, with timestamp, actor colored according to its model, and a single-line summary

#### Scenario: Large tool result

- **WHEN** a tool result has many lines
- **THEN** the log shows only a single-line summary indicating the omitted size

#### Scenario: Sub-agent activity

- **WHEN** a running sub-agent invokes a tool
- **THEN** the log receives an entry with that agent as the actor and a single-line summary of what it did

### Requirement: Keyboard shortcuts

The interface SHALL provide, at minimum, shortcuts to quit the observer, pause and resume automatic log scrolling, toggle a help overlay listing shortcuts, move the divider between the graph and the log up and down, and open the panel command console.

The divider keys SHALL be `[` (up one line), `]` (down one line), `{` (up five lines), and `}` (down five lines). The console key SHALL be `/`.

#### Scenario: Quit

- **WHEN** the user triggers the quit shortcut
- **THEN** the observer restores the terminal to its previous state and exits with exit code zero

#### Scenario: Scrolling paused

- **WHEN** the user pauses automatic scrolling
- **THEN** new entries continue to accumulate, the reading position does not move, and the interface indicates that scrolling is paused

#### Scenario: Move the divider with the keyboard

- **WHEN** the user presses `[` or `]`
- **THEN** the graph height changes by one line in the requested direction, respecting minimum heights, and the shortcut is listed in help

#### Scenario: Move the divider five lines at a time

- **WHEN** the user presses `{` or `}`
- **THEN** the graph height changes by five lines in the requested direction, respecting minimum heights, and the shortcut is listed in help

#### Scenario: Open the console

- **WHEN** the user presses `/`
- **THEN** the panel command console opens and the shortcut is listed in help

### Requirement: Small terminal behavior

The interface SHALL remain legible in narrow or short terminals, shrinking regions in priority order rather than clipping content arbitrarily, and SHALL react to resizing without restarting.

As long as the user has not adjusted the divider, the agent tree SHALL have priority over the log when competing for vertical space: the log SHALL shrink down to a floor of **four lines** before the tree loses space, and the tree SHALL NOT be hidden due to lack of height.

When the user has adjusted the divider, the graph height SHALL be the chosen height, clamped against the minimums of the current area, and the user's choice SHALL take precedence over the tree's automatic priority.

When the area shared by the graph and the log cannot fit both divider minimums, the divider SHALL step aside and the automatic shrinking rules above apply: the divider SHALL NOT introduce a new small-terminal failure mode.

#### Scenario: Contested height

- **WHEN** the tree needs more height than remains on screen
- **THEN** the log shrinks down to four lines and the tree takes the rest, instead of the tree being collapsed

#### Scenario: Tree taller than the entire screen

- **WHEN** even with the log at its four-line floor the tree does not fit
- **THEN** the tree displays what fits and indicates how many active agents are not being shown, remaining visible

#### Scenario: Narrow terminal

- **WHEN** the terminal width drops below what is needed for all tree columns
- **THEN** the tree remains visible with the columns closest to the root and an indicator of how many active agents were omitted

#### Scenario: Resizing

- **WHEN** the terminal is resized while observing
- **THEN** the layout reorganizes without losing session state or log contents, and the tree is redrawn at the new width

#### Scenario: Resizing with an adjusted divider

- **WHEN** the user has adjusted the divider and the terminal is resized
- **THEN** the graph keeps the same chosen absolute height, clamped against the new minimums, without scaling proportionally

#### Scenario: Adjusted divider in an area smaller than both minimums

- **WHEN** the user has adjusted the divider and the area for the graph and log becomes smaller than the sum of both minimums
- **THEN** the automatic shrinking rules apply, with the graph on the first line and the log at its floor, and the chosen height remains remembered for when the area can fit it again

### Requirement: Visible errors without crashing

Read failures, unrecognized lines, and loss of the observed file SHALL be communicated within the interface itself, without crashing the application or polluting the screen with stack traces.

#### Scenario: Observed file disappears

- **WHEN** the observed transcript is removed during observation
- **THEN** the interface indicates that the session is no longer available, preserves the last displayed state, and continues responding to shortcuts

#### Scenario: Unrecognized lines

- **WHEN** the observer encounters lines it does not know how to interpret
- **THEN** the status bar shows a counter of those lines, without interrupting updates to the other regions

### Requirement: Active agent tree

The graph region SHALL present the **running** agents of the observed session as a horizontal tree: the main session in the leftmost column, and each delegation level in a column to its right, connected by visible connectors.

The displayed depth SHALL be the true depth: an agent spawned by another agent SHALL appear in the column immediately following the agent that spawned it, and so on, with no fixed level limit.

Each tree node SHALL be compact, with at most two lines of content, and SHALL present:

1. in the border title itself, the agent's name accompanied by a square in the model family's color and the model name in text;
2. as content, the task description, abbreviated to fit, accompanied by a running indicator.

A node SHALL NOT display an activity gauge, percentage, progress bar, or any other number that Claude Code does not provide.

When space cannot fit all running agents, the system SHALL reduce each node's information in priority order — first the agent name and model in the title, then whatever else is necessary — until only the abbreviated description remains. Degradation SHALL be decided by actually laying out each candidate stage and counting the agents each one hides, and SHALL NOT be decided by space estimation. Once that is exhausted, the system SHALL reduce each agent to a **mark in the model family's color**, with no box and no text, preserving the tree connections. Only after this final tier SHALL the system omit agents. Node width SHALL shrink along with the screen.

In this final tier, the tree communicates structure and count, not identity: each agent's identity remains available in the log, and counts by state remain in the footer. This is the only situation where color has no textual equivalent on the node itself, and it exists so more agents fit on screen instead of being hidden.

The system SHALL NOT leave enough free space for another node while any running agent remains hidden.

An agent that is no longer running SHALL leave the tree; its record remains in the log and in the footer count.

An already-finished agent that still lies on the path to a running descendant SHALL be displayed as a pass-through node, visually distinct from an active node, so that no branch appears detached.

The root node SHALL use the **same motion indicator** as running nodes while the session is busy, and a static indicator when it is idle: whoever is working moves on screen, whether it is the session or an agent.

#### Scenario: Three-level delegation

- **WHEN** the session has a running sub-agent that in turn spawned another running sub-agent
- **THEN** the tree shows three columns — main session, the sub-agent, and the sub-sub-agent — with connectors linking each node to the one that spawned it

#### Scenario: Agent completes during observation

- **WHEN** an agent that was in the tree finishes
- **THEN** it disappears from the tree within one second, and the completed count in the footer increments

#### Scenario: Finished ancestor with a live descendant

- **WHEN** an agent finishes while one of its descendants is still running
- **THEN** the ancestor remains drawn as a pass-through node, distinct from an active node, and the descendant stays connected to the main session through the tree

#### Scenario: No running agents

- **WHEN** no sub-agent is running
- **THEN** the tree shows only the main session and an explicit empty state, and the other regions stay visible

#### Scenario: More active agents than fit

- **WHEN** the number of running agents exceeds the available area
- **THEN** the levels closest to the main session are displayed along with an indicator of how many active agents are not being shown

#### Scenario: Agent state is not binary

- **WHEN** an agent is interrupted, or its state cannot be determined
- **THEN** the node shows that state in text, distinct from "running" and "completed", and it is not treated as active for the purpose of remaining in the tree

#### Scenario: Compact node

- **WHEN** a running agent is displayed with sufficient space
- **THEN** the node shows, in the border title, the agent name with the model-colored square and the model name in text, and as content, the abbreviated description with the running indicator, and nothing else

#### Scenario: Many agents on screen

- **WHEN** the number of running agents does not fit with full nodes
- **THEN** nodes drop the agent name and model from the title, and then whatever else is necessary, until only the abbreviated description remains — and only then is the hidden-agents indicator used

#### Scenario: Connector pointing to the node

- **WHEN** a node is linked to the one that spawned it
- **THEN** the connector ends in a highlighted arrow aligned with the vertical center of the target node

### Requirement: Theme applied to the interface

The interface SHALL obtain all of its colors from the theme resolved by configuration, and SHALL NOT rely on hardcoded colors in code.

The **only exception** SHALL be the frame color when a session color is in effect, as specified in "Frame color following session color": in that case the color comes from the observed session or from the panel console, and takes precedence over the theme. Without a session color, the frame falls back to the theme.

Changing the terminal theme or configuration SHALL be reflected in the dashboard without code changes.

A warning about a theme configuration problem SHALL appear inside the interface itself, on a readable line, without preventing observation.

With no theme configured, the interface SHALL inherit foreground and background from the terminal in all regions, **with one exception**: the title bar and the status bar SHALL receive their own background so their labels stand out from the body of the dashboard. That background SHALL be a **named ANSI** color, never indexed or RGB, so it still comes from the user's palette; and text on top of it SHALL use a bright ANSI color, never the reset color, because the reset color is dark on a light-background terminal and text would disappear. No other region SHALL impose a background.

#### Scenario: Dashboard follows the terminal

- **WHEN** the user has not configured any theme
- **THEN** the dashboard is drawn with the terminal's colors, and no region imposes its own background other than the title bar and the status bar

#### Scenario: Bar strips readable on light and dark terminals

- **WHEN** the user has not configured any theme and observes the dashboard
- **THEN** the title bar and status bar appear with a named ANSI background color and bright ANSI text color, readable on both light- and dark-background terminals, while the rest of the dashboard keeps the terminal background

#### Scenario: User theme in effect

- **WHEN** a valid active theme is configured
- **THEN** that theme's colors appear in the graph, log, and legend, consistently across all three regions

#### Scenario: Session color overrides theme color

- **WHEN** a session color is in effect and the theme declares a different frame color
- **THEN** the frame uses the session color, while all other colors continue to come from the theme

#### Scenario: Invalid configuration

- **WHEN** the theme configuration could not be applied
- **THEN** the dashboard keeps observing the session with the terminal theme and displays a line explaining the problem

### Requirement: Footer with status bar

The footer SHALL display a status bar containing, at minimum: the count of running agents, the count of completed agents, the session state, and the accumulated token totals, separated from the log panel by a horizontal rule.

The footer SHALL NOT display the command line of the observed session.

The interface SHALL NOT provide a prompt input field for the observed session or any way to send commands, text, or signals to it. The panel command console SHALL be the only text input, SHALL modify only the dashboard's presentation, and SHALL appear only while open.

While the console is open, it SHALL occupy the status bar line and SHALL NOT alter the height of any screen region.

#### Scenario: User types on screen

- **WHEN** the console is closed and the user types text that does not match a shortcut
- **THEN** nothing is sent to the observed session and no input field appears

#### Scenario: Console does not shift the screen

- **WHEN** the console is opened and closed
- **THEN** all five regions keep the same heights, and the status bar reappears upon closing

#### Scenario: Aggregate state visible

- **WHEN** sub-agents are running
- **THEN** the status bar shows how many are running and how many have completed, and indicates that the session is busy

#### Scenario: Completed agents stay counted

- **WHEN** all sub-agents have finished and left the tree
- **THEN** the status bar continues to show how many completed, and the tree shows only the main session

### Requirement: Declared and configurable frame rate

The interface SHALL have a **declared frame rate**, in frames per second, with an **explicit default of 4 frames per second**, and that value SHALL be configurable by the user. The rate SHALL NOT be a hidden constant: the active value and the default SHALL be documented where the user inspects options.

The frame rate SHALL be the maximum cadence of animation, i.e., the motion indicating execution. It SHALL NOT cap the latency with which a state change reaches the screen: an observed change SHALL be drawn without waiting for the next animation frame.

Animation SHALL run while there is **work to show**: the session is busy **or** at least one agent is running. The session's state SHALL NOT halt the animation of a live agent — whoever is working moves on screen, whether it is the session or an agent.

The interface SHALL NOT redraw when nothing has changed and nothing is animating. A region SHALL only be redrawn when the displayed state changed, when the terminal was resized, or when an ongoing animation requests a new frame. As an observable consequence, the dashboard with an idle session and no new events SHALL cost near-zero CPU, and the cost with a busy session SHALL scale with the frame rate and with what changes on screen, not with the screen size.

An invalid frame rate value (non-numeric, zero, negative, or out of the accepted range) SHALL be ignored, SHALL make the interface use the default, and SHALL be communicated within the interface on a readable line, without preventing observation.

#### Scenario: Busy session animates at the declared rate

- **WHEN** the session is busy and the active frame rate is N frames per second
- **THEN** the motion indicator of the root node and running nodes advances, and the number of animation frames drawn per second does not exceed N

#### Scenario: Idle session with running agents

- **WHEN** the session is not busy and at least one agent is running
- **THEN** the motion indicator of the running nodes advances at the declared rate, and the dashboard redraws even though the session is idle

#### Scenario: Idle session with no agents does not redraw

- **WHEN** the session is idle, no agent is running, the indicator is static, and neither a new event arrives nor the terminal is resized
- **THEN** the interface does not redraw any region, and the measured CPU cost of the stationary dashboard stays near zero

#### Scenario: State change while session is idle

- **WHEN** the session is idle and a new event is read, or an agent changes state
- **THEN** the affected region is drawn within one second, even though no animation is running

#### Scenario: Non-default frame rate

- **WHEN** the user configures a valid frame rate different from the default and observes a busy session
- **THEN** the animation advances at the configured rate, and the default rate no longer applies

#### Scenario: Unconfigured frame rate

- **WHEN** the user has not configured a frame rate
- **THEN** the interface uses the default of 4 frames per second and shows no warning

#### Scenario: Invalid frame rate value

- **WHEN** the configuration specifies an invalid frame rate, such as text, zero, or a negative number
- **THEN** observation continues normally at the default rate, and the interface displays a line explaining that the value was ignored

### Requirement: Self CPU cost indicator

The interface SHALL continuously display the **CPU cost of the observer process itself**, as a percentage of **one core**, measured as CPU time consumed by the process over elapsed wall-clock time, so values from different runs are comparable. The indicator SHALL sit in the title bar and SHALL update while the dashboard is open, at a declared interval.

The measurement SHALL be obtained by the process itself, without relying on any external tool installed by the user.

The indicator SHALL be labeled compactly in text (`cpu N.N%`), without repeating the word "observer" or the unit in the bar, provided the **nature and unit** of the measurement — CPU cost **of the observer itself**, as a percentage of **one core** — are documented in command-line help (`--help`). The indicator SHALL NOT be presented as task, agent, or session progress: it SHALL NOT use a bar, gauge, or completion percentage, and SHALL NOT be confusable with a progress number that Claude Code does not provide.

When the measurement cannot be obtained, the indicator SHALL display the value as **unknown**, and SHALL NOT show zero or keep a stale value as if it were current.

#### Scenario: Value appears and updates

- **WHEN** the dashboard is open observing a session
- **THEN** the title bar displays the observer's CPU cost as a percentage of one core, and the value is recalculated at the declared interval while the dashboard remains open

#### Scenario: Value reflects load

- **WHEN** the dashboard transitions from an idle session with no events to a busy session with many agents
- **THEN** the displayed value reflects the cost change on the next update

#### Scenario: Not task progress

- **WHEN** the indicator is shown alongside the session node and agent nodes
- **THEN** it appears labeled in compact text (`cpu N.N%`), with no bar or gauge, and no node displays that value as work progress

#### Scenario: Measurement unavailable

- **WHEN** the operating system does not allow reading the process's CPU consumption
- **THEN** the indicator shows the value as unknown, never as zero, and the rest of the interface keeps updating normally

### Requirement: User-adjustable divider

The user SHALL be able to adjust the divider between the graph and the log by dragging it up or down with the mouse. Dragging SHALL change the height of the graph region, and the log SHALL take the remaining height.

Both regions SHALL have a minimum height and the divider SHALL NOT cross them: the graph SHALL keep at least **three lines** and the log SHALL keep at least **three lines**.

A keyboard equivalent SHALL exist for moving the divider; the mouse SHALL NOT be the only path.

The chosen height SHALL be remembered for the duration of the run: after the terminal shrinks and returns to its previous size, the graph SHALL recover the chosen height. The divider position SHALL apply only to the current run and SHALL NOT be persisted.

When the graph height changes, how many agents fit SHALL be decided by real layout, as in all other tree degradation cases, and never by estimation.

Drag events SHALL be coalesced: during a drag the interface SHALL redraw at most once per frame, without exceeding the declared frame rate.

Mouse capture SHALL be enabled only while the dashboard is running and SHALL be disabled on every exit: quit shortcut, Ctrl-C as a key, external SIGINT or SIGTERM, and panic.

#### Scenario: Drag up

- **WHEN** the user drags the divider upward
- **THEN** the graph region becomes shorter, the log becomes taller, and the divider follows the cursor

#### Scenario: Drag down

- **WHEN** the user drags the divider downward
- **THEN** the graph region becomes taller, the log becomes shorter, and the divider follows the cursor

#### Scenario: Log minimum limit

- **WHEN** the user drags the divider down past the point where the log would have fewer than three lines
- **THEN** the divider stops where the log has three lines and the log does not become shorter than that

#### Scenario: Graph minimum limit

- **WHEN** the user drags the divider up past the point where the graph would have fewer than three lines
- **THEN** the divider stops where the graph has three lines and the graph does not become shorter than that

#### Scenario: Chosen height remembered across resize

- **WHEN** the user adjusts the divider, the terminal shrinks so the chosen height cannot fit, and then returns to its previous size
- **THEN** during shrinking the graph is clamped against the minimums, and upon returning it recovers the exact chosen height

#### Scenario: Keyboard alternative to mouse

- **WHEN** the terminal does not support mouse input and the user uses the divider movement shortcuts
- **THEN** the divider moves within the same limits as dragging

#### Scenario: Tree redistributed for the new height

- **WHEN** the graph height changes and the running agents no longer fit, or now fit
- **THEN** the tree is actually laid out again and the hidden-agents indicator reflects the result

#### Scenario: Burst of drag events

- **WHEN** many drag events arrive within a single frame interval
- **THEN** the interface redraws at most once in that frame, using the latest cursor position

#### Scenario: Position is not persisted

- **WHEN** the observer is closed and started again
- **THEN** the divider starts at the automatic height, without remembering the previous adjustment

#### Scenario: Terminal restored after exit

- **WHEN** the observer exits via `q`, Ctrl-C as a key, external SIGINT or SIGTERM, or panic
- **THEN** mouse capture is disabled and the terminal returns to its previous state, without emitting mouse escape sequences on every movement

### Requirement: Panel command console

The interface SHALL provide a **panel** command console, opened with the `/` key, that modifies only the dashboard's presentation and SHALL NOT send anything to the observed session.

While the console is open, typed keys SHALL go to the command line and SHALL NOT trigger shortcuts. The console SHALL close on `Esc`, on confirming an empty line, and on backspace when the line is already empty, while the shortcut to quit the observer SHALL remain available from within it.

An unknown command or rejected argument SHALL keep the console open with a readable message and SHALL NOT change anything.

#### Scenario: Open and type

- **WHEN** the user presses `/` and types text
- **THEN** a command line appears showing what was typed, no shortcut is triggered, and nothing is sent to the observed session

#### Scenario: Quit from inside the console

- **WHEN** the console is open and the user triggers the observer quit shortcut
- **THEN** the observer restores the terminal and exits with exit code zero

#### Scenario: Close without executing

- **WHEN** the console is open and the user presses `Esc`
- **THEN** the console closes, what was typed is discarded, and nothing in the dashboard changes

#### Scenario: Rejected command

- **WHEN** the user confirms a command the dashboard does not recognize
- **THEN** the console stays open, displays a message stating what was rejected, and no color or dashboard state changes

### Requirement: Frame color following session color

The dashboard frame SHALL be painted with the session color when one is present, and with the theme color when none is present.

The session color SHALL come from two sources, in this order of precedence: the choice made in the panel console, valid only for the current run; and, in its absence, the color recorded by the observed session in the transcript. The console SHALL provide a way to clear the choice and resume following the transcript.

A color explicitly reset to default SHALL use the theme color, and SHALL be distinct from never having made a choice. A color name that the dashboard does not recognize SHALL use the theme color and SHALL NOT be substituted with another color.

The active color SHALL be available **in text** in the status bar, including the case where the dashboard does not paint that color and keeps the theme color.

#### Scenario: Color recorded by the observed session

- **WHEN** the observed session recorded a known color and the user has not chosen one in the console
- **THEN** the frame is drawn in that color and the status bar names the color in text

#### Scenario: Panel choice overrides session color

- **WHEN** the observed session recorded a color and the user chooses another one in the console
- **THEN** the frame switches to the color chosen in the console

#### Scenario: Resume following the observed session

- **WHEN** the user clears the panel color choice in the console
- **THEN** the frame reverts to the color recorded by the observed session, or to the theme color if there is none

#### Scenario: Unknown color name in the transcript

- **WHEN** the observed session recorded a color name the dashboard does not recognize
- **THEN** the frame uses the theme color, the dashboard continues observing without error, and the status bar shows the recorded name indicating it was not applied
