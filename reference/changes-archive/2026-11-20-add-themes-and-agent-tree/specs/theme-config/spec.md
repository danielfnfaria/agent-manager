## Purpose

Resolves which theme the dashboard uses: by default the terminal's own palette, and whenever the user prefers, a custom theme declared in a configuration file, without a broken file crashing observation.

## ADDED Requirements

### Requirement: Configuration file location

The system SHALL look for configuration at `<config directory>/opencow/config.toml`, where the config directory is given by the `XDG_CONFIG_HOME` environment variable when set and non-empty, and `~/.config` otherwise.

Absence of the file SHALL be the normal case, not an error.

#### Scenario: No configuration file

- **WHEN** the file does not exist
- **THEN** the dashboard opens normally with the terminal theme, with no error warning

#### Scenario: Overridden config directory

- **WHEN** `XDG_CONFIG_HOME` points to a directory containing `opencow/config.toml`
- **THEN** that file takes effect rather than the one under `~/.config`

### Requirement: Default theme inherited from the terminal

In the absence of a configured theme, the system SHALL use the user's terminal colors, so the dashboard matches the palette and lightness already configured there instead of imposing its own colors.

#### Scenario: Light terminal

- **WHEN** the terminal uses a light background and the user has not configured a theme
- **THEN** the dashboard renders using the terminal's colors, legible on a light background

#### Scenario: Custom terminal palette

- **WHEN** the user changes the terminal emulator's palette
- **THEN** the dashboard adopts the new colors without changing the dashboard's own configuration

### Requirement: User-declared themes

The system SHALL allow declaring themes in the configuration file and choosing which one is active. Each theme SHALL allow defining, at a minimum, the color of each model family and the status colors (error, running, completed), accepting both terminal color names and hexadecimal values.

A theme SHALL be allowed to be partial: any color it does not declare SHALL continue coming from the terminal.

#### Scenario: Complete theme

- **WHEN** the configuration declares a theme with all colors and selects it as active
- **THEN** the dashboard uses those exact colors in the graph, log, and legend

#### Scenario: Partial theme

- **WHEN** the active theme declares only the color for one model family
- **THEN** that family uses the declared color and all others continue coming from the terminal

#### Scenario: Non-existent active theme

- **WHEN** the configuration selects an active theme that is not declared
- **THEN** the dashboard uses the terminal theme and displays a readable warning naming the missing theme

### Requirement: Invalid configuration does not interrupt observation

A syntax error in the file, an invalid color value, or an unknown field SHALL produce a readable warning in the interface and preserve the terminal theme. The system SHALL NOT exit, SHALL NOT display a stack trace, and SHALL NOT fail to observe the session because of configuration.

#### Scenario: Malformed TOML

- **WHEN** the file is not valid TOML
- **THEN** the dashboard opens with the terminal theme and displays a line stating that the configuration could not be read

#### Scenario: Invalid color

- **WHEN** a theme declares a value that is not a recognizable color
- **THEN** that specific color is ignored and replaced by the terminal default, with a warning identifying the field

#### Scenario: Unreadable file

- **WHEN** the file exists but cannot be read due to missing permissions
- **THEN** the dashboard opens with the terminal theme and shows a warning, without exiting
