## MODIFIED Requirements

### Requirement: Screen composition

The interface SHALL occupy the entire terminal screen and SHALL display, from top to bottom, the following regions: a title bar identifying the session and the observed source (`Claude Code` or `Antigravity`); a color legend; a graph region showing the active agents tree rooted at the main session; a divider rule separating the graph from the log; an event log panel; and a footer with the status bar.

#### Scenario: Active session with sub-agents

- **WHEN** the observed session is active and has running sub-agents
- **THEN** all regions are visible simultaneously, with no scrolling needed to see the tree root, active agents, and status bar

#### Scenario: Session without sub-agents

- **WHEN** the session has no running sub-agents
- **THEN** the graph region displays the main session with an explicit empty state and the remaining regions stay visible

#### Scenario: Divider between graph and log

- **WHEN** the interface is drawn
- **THEN** a divider spans the screen width between the graph region and the log panel

#### Scenario: Title bar identifies Antigravity session

- **WHEN** the panel observes an Antigravity CLI session
- **THEN** the title bar identifies the source as `Antigravity` instead of `Claude Code`, and missing fields continue to be handled per the contract (no invented values)

### Requirement: Colors by role

The interface SHALL assign a color to each node according to the model family it uses — covering Claude families (`opus`, `sonnet`, `haiku`), Gemini families (`gemini-pro`, `gemini-flash`, `gemini`), and `unknown` — consistently across the graph, log, and legend, and the legend SHALL declare the meaning of every color in use. Colors SHALL come from the resolved theme rather than hardcoded constants.

Information conveyed by color SHALL also be available in text for users who cannot distinguish colors or use a monochrome terminal.

#### Scenario: Legend matches graph

- **WHEN** the session uses more than one model family
- **THEN** the legend lists each present family in the same color used on the corresponding nodes and log entries

#### Scenario: Antigravity session with distinct Gemini models

- **WHEN** the main session uses a Pro/Neon-tier Gemini model (such as `gemini-4-neon-high`) and a sub-agent uses a Flash/Hydrogen-tier Gemini model (such as `gemini-4-hydrogen-tiered-high`)
- **THEN** each node receives its family's color (`gemini-pro` and `gemini-flash`), the legend lists exactly those two families with the same colors, and model names appear abbreviated and legible in text

#### Scenario: Colorless terminal

- **WHEN** the terminal does not support color or color is disabled
- **THEN** model and state remain legible in text with no loss of information

#### Scenario: Theme switch

- **WHEN** the active theme changes and the session is observed again
- **THEN** each family's color changes accordingly, and the legend continues matching what is drawn
