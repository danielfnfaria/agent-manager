## MODIFIED Requirements

### Requirement: Screen composition

The interface SHALL occupy the full terminal screen and SHALL present, from top to bottom, the following regions: a title bar identifying the session; a color legend; a graph region showing the tree of active agents rooted at the main session; a divider, shaped as a rule, separating the graph from the log; an event log panel; and a footer with the status bar.

#### Scenario: Ongoing session with sub-agents

- **WHEN** the observed session is active and has running sub-agents
- **THEN** all regions are visible at the same time, with no scrolling needed to see the root of the tree, the active agents, and the status bar

#### Scenario: Session without sub-agents

- **WHEN** the session has no running sub-agents
- **THEN** the graph region displays the main session with an explicit empty state and the remaining regions stay visible

#### Scenario: Divider between graph and log

- **WHEN** the interface is drawn
- **THEN** a divider spans the width of the screen between the graph region and the log panel

### Requirement: Keyboard shortcuts

The interface SHALL provide, at a minimum, shortcuts to quit the observer, pause and resume automatic log scrolling, toggle the help display listing shortcuts, and move the divider between the graph and the log up and down.

The divider keys SHALL be `[` (up one row), `]` (down one row), `{` (up five rows), and `}` (down five rows).

#### Scenario: Quit

- **WHEN** the user triggers the quit shortcut
- **THEN** the observer restores the terminal to its previous state and exits with exit code zero

#### Scenario: Paused scrolling

- **WHEN** the user pauses automatic scrolling
- **THEN** new entries continue to be accumulated, the reading position does not move, and the interface indicates that scrolling is paused

#### Scenario: Move the divider via keyboard

- **WHEN** the user triggers `[` or `]`
- **THEN** the graph height changes by one row in the requested direction, respecting minimum heights, and the shortcut appears in the list shown by help

#### Scenario: Move the divider five rows at a time

- **WHEN** the user triggers `{` or `}`
- **THEN** the graph height changes by five rows in the requested direction, respecting minimum heights, and the shortcut appears in the list shown by help

### Requirement: Small terminal behavior

The interface SHALL remain legible in narrow or short terminals, shrinking regions in priority order instead of arbitrarily clipping content, and SHALL react to resizing without restarting.

While the user has not adjusted the divider, the agent tree SHALL take priority over the log in the competition for vertical space: the log SHALL shrink down to a floor of **four rows** before the tree loses space, and the tree SHALL NOT be hidden due to lack of height.

When the user has adjusted the divider, the graph height SHALL be the chosen height, clamped against the minimums of the current area, and the user's choice SHALL take precedence over the tree's automatic priority.

When the area shared by the graph and the log cannot fit both divider minimums, the divider SHALL step out of the way and the automatic reduction rules above apply: the divider SHALL NOT introduce a new small-terminal case.

#### Scenario: Contested height

- **WHEN** the tree needs more height than remains on screen
- **THEN** the log shrinks down to four rows and the tree takes the rest, instead of the tree being collapsed

#### Scenario: Tree taller than the entire screen

- **WHEN** even with the log at the four-row floor the tree does not fit
- **THEN** the tree displays what fits and indicates how many active agents are not being shown, remaining visible

#### Scenario: Narrow terminal

- **WHEN** the terminal width drops below what is needed for all tree columns
- **THEN** the tree remains visible with the columns closest to the root and the indicator of how many active agents were left out

#### Scenario: Resizing

- **WHEN** the terminal is resized during observation
- **THEN** the layout reorganizes without losing session state or log content, and the tree is redrawn at the new width

#### Scenario: Resizing with an adjusted divider

- **WHEN** the user adjusted the divider and the terminal is resized
- **THEN** the graph keeps the same chosen absolute height, clamped against the new minimums, without scaling proportionally

#### Scenario: Adjusted divider in an area smaller than both minimums

- **WHEN** the user adjusted the divider and the graph+log area becomes smaller than the sum of both minimums
- **THEN** the automatic reduction rules apply, with the graph on the first row and the log at the floor, and the chosen height remains stored for when the area can fit it again

## ADDED Requirements

### Requirement: User-adjustable divider

The user SHALL be able to adjust the divider between the graph and the log by dragging it up or down with the mouse. Dragging SHALL change the height of the graph region, and the log SHALL take the remaining height.

Both regions SHALL have a minimum height and the divider SHALL NOT cross them: the graph SHALL keep at least **three rows** and the log SHALL keep at least **three rows**.

A keyboard equivalent SHALL exist for moving the divider; the mouse SHALL NOT be the only path.

The chosen height SHALL be remembered during the run: after the terminal shrinks and returns to its previous size, the graph SHALL recover the chosen height. The divider position SHALL apply only to the current run and SHALL NOT be persisted.

When the graph height changes, how many agents fit SHALL be decided by real placement, as in the other tree degradation cases, and never by estimation.

Drag events SHALL be coalesced: during a drag the interface SHALL redraw at most once per frame, without exceeding the declared frame rate.

Mouse capture SHALL be enabled only while the panel is running and SHALL be disabled on every exit: quitting via shortcut, Ctrl-C as a key, external SIGINT or SIGTERM, and panic.

#### Scenario: Drag up

- **WHEN** the user drags the divider upward
- **THEN** the graph region becomes shorter, the log becomes taller, and the divider follows the cursor

#### Scenario: Drag down

- **WHEN** the user drags the divider downward
- **THEN** the graph region becomes taller, the log becomes shorter, and the divider follows the cursor

#### Scenario: Log minimum bound

- **WHEN** the user drags the divider downward past the point where the log would have fewer than three rows
- **THEN** the divider stops where the log has three rows and the log does not become smaller than that

#### Scenario: Graph minimum bound

- **WHEN** the user drags the divider upward past the point where the graph would have fewer than three rows
- **THEN** the divider stops where the graph has three rows and the graph does not become smaller than that

#### Scenario: Chosen height remembered across resize

- **WHEN** the user adjusts the divider, the terminal shrinks so that the chosen height does not fit, and then returns to its previous size
- **THEN** while shrunk the graph is clamped against the minimums, and upon returning it recovers the exact chosen height

#### Scenario: Keyboard as an alternative to mouse

- **WHEN** the terminal does not support mouse input and the user triggers the divider movement shortcuts
- **THEN** the divider moves within the same bounds as dragging

#### Scenario: Tree redistributed for the new height

- **WHEN** the graph height changes and the number of running agents no longer fits, or now fits
- **THEN** the tree is actually repositioned and the hidden-agents indicator reflects the result

#### Scenario: Drag burst

- **WHEN** many drag events arrive within a single frame interval
- **THEN** the interface redraws at most once in that frame, using the most recent cursor position

#### Scenario: Position is not persisted

- **WHEN** the observer is closed and started again
- **THEN** the divider starts at the automatic height, without remembering the previous adjustment

#### Scenario: Terminal restored after exiting

- **WHEN** the observer exits via `q`, Ctrl-C as a key, external SIGINT or SIGTERM, or panic
- **THEN** mouse capture is disabled and the terminal returns to its previous state, without emitting mouse escape sequences on every movement
