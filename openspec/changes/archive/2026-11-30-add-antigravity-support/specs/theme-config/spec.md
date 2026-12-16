## MODIFIED Requirements

### Requirement: User-declared themes

The system SHALL allow declaring themes in the configuration file and selecting which one is active. Each theme SHALL allow defining, at a minimum, the color of each model family (`opus`, `sonnet`, `haiku`, `gemini_pro`, `gemini_flash`, `gemini`, `unknown`) and state colors (error, running, completed), accepting both terminal color names and hexadecimal values.

A theme SHALL be allowed to be partial: any color it does not declare SHALL continue coming from the default theme inherited from the terminal, without warning or error.

#### Scenario: Complete theme

- **WHEN** configuration declares a theme with all colors and sets it as active
- **THEN** the panel uses those exact colors across the graph, log, and legend

#### Scenario: Partial theme

- **WHEN** the active theme declares only one model family's color (for example only `opus`, or only `gemini_pro`)
- **THEN** that family uses the declared color and all other colors continue coming from the terminal-inherited default

#### Scenario: Missing active theme

- **WHEN** configuration selects an active theme that is not declared
- **THEN** the panel uses the terminal theme and displays a legible warning stating which theme was not found
