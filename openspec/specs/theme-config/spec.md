# theme-config Specification

## Purpose

Resolves which theme the dashboard uses: by default the terminal's own palette, and whenever the user prefers, a custom theme declared in a configuration file, without a broken file taking down observation.

## Requirements

### Requirement: Configuration file location

The system SHALL look for configuration at `<config directory>/agent-monitor/config.toml`, where the config directory is the value of the `XDG_CONFIG_HOME` environment variable when set and non-empty, and `~/.config` otherwise.

The absence of the file SHALL be the normal case, not an error.

#### Scenario: No configuration file

- **WHEN** the file does not exist
- **THEN** the dashboard opens normally with the terminal theme, with no error warning

#### Scenario: Overridden config directory

- **WHEN** `XDG_CONFIG_HOME` points to a directory containing `agent-monitor/config.toml`
- **THEN** that file takes effect instead of the one under `~/.config`

### Requirement: Default theme inherited from the terminal

In the absence of a configured theme, the system SHALL use the user's terminal colors, so the dashboard follows the palette and brightness already configured there instead of imposing its own colors. Foreground and background SHALL be inherited from the terminal in **all regions except the title bar and the status bar**.

The title bar and status bar SHALL receive their own background, making their labels stand out from the rest of the dashboard. That background SHALL be a **named ANSI** color, never indexed or RGB, so it still comes from the user's palette. Text on top of it SHALL use a bright ANSI color and SHALL NOT use the reset color, so the strip stays legible on a light-background terminal.

#### Scenario: Light terminal

- **WHEN** the terminal uses a light background and the user has not configured a theme
- **THEN** the dashboard renders with the terminal's colors, legible on a light background

#### Scenario: Custom terminal palette

- **WHEN** the user changes the terminal emulator's palette
- **THEN** the dashboard picks up the new colors without any change to the dashboard's own configuration

#### Scenario: Title and status strips readable on any terminal

- **WHEN** the user has not configured a theme and the terminal uses either a light or dark background
- **THEN** the title bar and status bar have a named ANSI background color and bright ANSI text color, never the reset color, and remain legible; all other regions preserve the terminal's foreground and background

### Requirement: User-declared themes

The system SHALL allow declaring themes in the configuration file and selecting which one is active. Each theme SHALL allow defining, at minimum, the color of each model family (`opus`, `sonnet`, `haiku`, `gemini_pro`, `gemini_flash`, `gemini`, `unknown`) and state colors (error, running, completed), accepting both terminal color names and hexadecimal values.

A theme SHALL be allowed to be partial: any color it does not declare SHALL continue coming from the default theme inherited from the terminal, with no warning or error.

#### Scenario: Complete theme

- **WHEN** the configuration declares a theme with all colors and sets it as active
- **THEN** the dashboard uses those exact colors in the graph, log, and legend

#### Scenario: Partial theme

- **WHEN** the active theme declares only the color of one model family (for example only `opus`, or only `gemini_pro`)
- **THEN** that family uses the declared color and all others continue coming from the default inherited from the terminal

#### Scenario: Non-existent active theme

- **WHEN** the configuration specifies an active theme that is not declared
- **THEN** the dashboard uses the terminal theme and displays a readable warning naming the theme that was not found

### Requirement: Invalid configuration does not interrupt observation

A syntax error in the file, an invalid color value, or an unknown field SHALL result in a readable warning in the interface while keeping the terminal theme. The system SHALL NOT exit, SHALL NOT display a stack trace, and SHALL NOT stop observing the session because of configuration.

#### Scenario: Malformed TOML

- **WHEN** the file is not valid TOML
- **THEN** the dashboard opens with the terminal theme and displays a line stating that the configuration could not be read

#### Scenario: Invalid color

- **WHEN** a theme declares a value that is not a recognizable color
- **THEN** that specific color is ignored and replaced by the terminal's color, with a warning identifying the field

#### Scenario: Unreadable file

- **WHEN** the file exists but cannot be read due to missing permissions
- **THEN** the dashboard opens with the terminal theme and shows a warning, without exiting
