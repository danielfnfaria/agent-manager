## Why

Claude Code writes to the transcript the color the user picked with `/color`
(`{"type":"agent-color","agentColor":"<color>"}`). The panel reads that event, stores the color in
state, and **does not use it**: it draws the border in the theme's green. Observing the session
while painting the border a different color is a visible inconsistency. Beyond that, there is no
way for the user to change the panel's color without editing configuration and restarting.

## What Changes

- The `/` key SHALL open a **panel command console**, on the status bar row.
- First and only command: `color`. `color <name>` changes the border color; `color default`
  returns to the theme color; `color auto` clears the override and resumes following the transcript.
- **Two sources, with precedence**: by default the border follows the color `/color` wrote to the
  transcript; a choice made in the panel console overrides it for the current run only.
- The palette is Claude Code's, in RGB: `red #DC2626`, `blue #6A9BCC`, `green #16A34A`,
  `yellow #CA8A04`, `purple #827DBD`, `orange #D97757`, `pink #C46686`, `cyan #0891B2`.
- A name outside the list is **rejected** in the console, with a message, and does not change the
  color. An unknown name coming from the transcript is not an error: the border stays on the theme
  color.
- The active color SHALL appear **as text** in the status bar, because color is not a sole carrier
  of information.
- While the console is open there are no shortcuts: `q` types a `q`. `Ctrl+C` always exits.
- The console **occupies the status bar row** while open: no region changes height and the vertical
  space competition is not reopened.
- **Out of scope**: persisting the chosen color (applies only to the current run); any way of
  sending anything to the observed session; commands other than `color`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `observer-tui`: adds "Panel command console" and "Border color following session color"; modifies
  "Keyboard shortcuts" (`/`), "Footer with status bar" (the console occupies the bar row, the color
  field, and the input-field `SHALL NOT` becomes qualified), and "Theme applied to the interface"
  (the sole exception where a color does not come from the theme).

## Impact

- `domain/src/event.rs`: `SessionColor::NAMES` and `name()` for display. Nothing else in domain.
- `app/src/tui/console.rs` (new): pure console reducer and `color` command parsing.
- `app/src/tui/keys.rs`: `/`, the `Enter` and `Backspace` keys, and the help line.
- `app/src/tui/layout.rs`: effective color in the snapshot, `Role::Border` resolved through it,
  console line in the footer, and the color field in the status bar.
- `app/src/tui/event_loop.rs`: input routing while the console is open and the color override.
- `app/src/tui/terminal.rs`: translation of `Enter` and `Backspace`.
- No new dependencies and no new configuration keys.
- Main risk: the open console swallowing exit keys and trapping the user — which is why `Ctrl+C`
  exits from inside it, and `Esc`, empty `Enter`, and empty `Backspace` close it.
