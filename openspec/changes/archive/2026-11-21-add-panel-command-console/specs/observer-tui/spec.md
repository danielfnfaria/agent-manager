## ADDED Requirements

### Requirement: Panel command console

The interface SHALL provide a **panel** command console, opened by the `/` key, that alters only the panel's presentation and SHALL NOT send anything to the observed session.

While the console is open, typed keys SHALL go to the command line and SHALL NOT trigger shortcuts. The console SHALL close on `Esc`, on confirming an empty line, and on deleting when the line is already empty, and the shortcut to quit the observer SHALL remain available from inside it.

An unknown command or a rejected argument SHALL keep the console open with a readable message and SHALL NOT change anything.

#### Scenario: Open and type

- **WHEN** the user triggers `/` and types text
- **THEN** a command line appears showing what was typed, no shortcut is triggered, and nothing is sent to the observed session

#### Scenario: Quit from inside the console

- **WHEN** the console is open and the user triggers the quit-observer shortcut
- **THEN** the observer restores the terminal and exits with exit code zero

#### Scenario: Close without executing

- **WHEN** the console is open and the user presses `Esc`
- **THEN** the console closes, what was typed is discarded, and nothing in the panel changes

#### Scenario: Rejected command

- **WHEN** the user confirms a command that the panel does not recognize
- **THEN** the console stays open, displays a message stating what was rejected, and no color or panel state changes

### Requirement: Border color following session color

The panel border SHALL be painted with the session color when one is set, and with the theme color when none is set.

The session color SHALL come from two sources, in this precedence order: the choice made in the panel console, valid only for the current run; and, in its absence, the color recorded by the observed session in the transcript. The console SHALL provide a way to clear the override and resume following the transcript.

A color explicitly reset to the default SHALL use the theme color, and SHALL be distinct from never having made a choice. A color name unknown to the panel SHALL use the theme color and SHALL NOT be replaced by another color.

The active color SHALL be available **as text** in the status bar, including the case where the panel does not paint that color and keeps the theme color.

#### Scenario: Color recorded by the observed session

- **WHEN** the observed session recorded a known color and the user has not chosen one in the console
- **THEN** the border is drawn in that color and the status bar names the color in text

#### Scenario: Panel choice overrides the session color

- **WHEN** the observed session recorded a color and the user chooses another in the console
- **THEN** the border switches to the color chosen in the console

#### Scenario: Resume following the observed session

- **WHEN** the user clears the panel color override in the console
- **THEN** the border returns to the color recorded by the observed session, or to the theme color if none exists

#### Scenario: Unknown color name in the transcript

- **WHEN** the observed session recorded a color name unknown to the panel
- **THEN** the border uses the theme color, the panel keeps observing without error, and the status bar shows the recorded name indicating that it was not applied

## MODIFIED Requirements

### Requirement: Keyboard shortcuts

The interface SHALL provide, at a minimum, shortcuts to quit the observer, pause and resume automatic log scrolling, toggle the help display listing shortcuts, move the divider between the graph and the log up and down, and open the panel command console.

The divider keys SHALL be `[` (up one row), `]` (down one row), `{` (up five rows), and `}` (down five rows). The console key SHALL be `/`.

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

#### Scenario: Open the console

- **WHEN** the user triggers `/`
- **THEN** the panel command console opens and the shortcut appears in the list shown by help

### Requirement: Footer with status bar

The footer SHALL display a status bar with, at a minimum: the count of running agents, the count of completed agents, the session state, and the accumulated token totals, separated from the log panel by a rule.

The footer SHALL NOT display the observed session's command line.

The interface SHALL NOT provide a prompt input field for the observed session nor any way to send commands, text, or signals to it. The panel command console SHALL be the only text input, SHALL alter only the panel's presentation, and SHALL appear only while open.

While the console is open, it SHALL occupy the status bar row and SHALL NOT change the height of any screen region.

#### Scenario: User types on screen

- **WHEN** the console is closed and the user types text that does not match a shortcut
- **THEN** nothing is sent to the observed session and no input field appears

#### Scenario: Console does not shift the screen

- **WHEN** the console is opened and closed
- **THEN** all five regions keep the same heights, and the status bar reappears upon closing

#### Scenario: Aggregate state visible

- **WHEN** there are running sub-agents
- **THEN** the status bar shows how many are running and how many have already completed, and indicates that the session is busy

#### Scenario: Completed agents remain counted

- **WHEN** all sub-agents have finished and left the tree
- **THEN** the status bar continues showing how many completed, and the tree shows only the main session

### Requirement: Theme applied to the interface

The interface SHALL obtain all of its colors from the theme resolved by configuration, and SHALL NOT rely on hard-coded colors.

The **only exception** SHALL be the border color when a session color is in effect, per "Border color following session color": in that case the color comes from the observed session or from the panel console, and takes precedence over the theme's border color. Without a session color, the border returns to the theme.

Changing the terminal theme or the configuration SHALL be reflected in the panel without code changes.

A warning about a problem in the theme configuration SHALL appear in the interface itself, on a readable line, without preventing observation.

With no configured theme, the interface SHALL inherit foreground and background from the terminal in all regions, **with one exception**: the title bar and the status bar SHALL receive their own background so their labels stand out from the body of the panel. That background SHALL be a **named ANSI** color, never indexed or RGB, so it still comes from the user's palette; and text on top of it SHALL use a bright ANSI color, never the reset color, because the reset color is dark on a light-background terminal and the text would disappear. No other region SHALL impose a background.

#### Scenario: Panel follows the terminal

- **WHEN** the user has not configured any theme
- **THEN** the panel is drawn with the terminal's colors, and no region imposes its own background other than the title bar and the status bar

#### Scenario: Bar strips legible on light and dark terminals

- **WHEN** the user has not configured any theme and observes the panel
- **THEN** the title bar and the status bar appear with a named ANSI background and bright ANSI text, legible on both light- and dark-background terminals, while the rest of the panel keeps the terminal background

#### Scenario: User theme in effect

- **WHEN** there is a valid active theme in configuration
- **THEN** that theme's colors appear in the graph, log, and legend consistently across all three regions

#### Scenario: Session color takes precedence over theme border

- **WHEN** a session color is in effect and the theme declares another border color
- **THEN** the border uses the session color, while all other colors still come from the theme

#### Scenario: Problematic configuration

- **WHEN** the theme configuration could not be applied
- **THEN** the panel continues observing the session using the terminal theme, and displays a line explaining the problem
