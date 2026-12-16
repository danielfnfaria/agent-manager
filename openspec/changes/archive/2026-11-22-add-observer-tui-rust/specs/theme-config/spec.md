## MODIFIED Requirements

### Requirement: Default theme inherited from terminal

In the absence of a configured theme, the system SHALL use the user's terminal colors so that the panel follows the palette and lightness already configured there instead of imposing its own colors. Foreground and background SHALL be inherited from the terminal in **all regions except the title bar and status bar**.

The title bar and status bar SHALL receive their own background, separating their labels from the rest of the panel. That background SHALL be a **named ANSI** color, never indexed or RGB, so that it still comes from the user's palette. Text over it SHALL use a light ANSI color and SHALL NOT use the reset color, so the bar remains legible in light-background terminals.

#### Scenario: Light terminal

- **WHEN** the terminal uses a light background and the user has not configured a theme
- **THEN** the panel renders with the terminal's colors, legible on a light background

#### Scenario: Custom terminal palette

- **WHEN** the user changes the terminal emulator's palette
- **THEN** the panel adopts the new colors with no changes to the panel's own configuration

#### Scenario: Title and status bars legible in any terminal

- **WHEN** the user has not configured a theme and the terminal uses either a light or dark background
- **THEN** the title bar and status bar have a named ANSI background and light ANSI text, never reset, and remain legible; all other regions preserve the terminal's foreground and background
