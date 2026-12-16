## Context

The panel already reads the `agent-color` event that Claude Code's `/color` writes to the transcript and stores the color in `SessionState::session_color()`, last-wins. That color never reached the screen: the border was painted with `theme.border`. Claude Code's RGB palette was already in `theme::outline_color`, with nothing calling it.

The panel is **read-only**, and the spec stated without qualification that it offers no input field. A command console forces a distinction between two things that until now were the same: input that commands **the observed session** (forbidden, and remains forbidden) and input that commands **the panel**.

## Goals / Non-Goals

**Goals**

- A key opens a panel command line, and the first command changes the border color.
- The panel respects the color chosen by the observed session without the user asking for anything.
- The user can override that color, and can undo the override.
- The active color is readable as text.

**Non-Goals**

- Persisting the color: it applies to the current run and does not become a configuration key.
- Sending anything to the observed session — text, command, or signal.
- Other commands beyond `color`. The console is the frame for the next command, not a shell.
- Command history, Tab completion, or moving a cursor along the line.

## Decisions

### D-a. The console occupies the status bar row

While open, the console **replaces** the status bar row; it does not add a row. Adding a row would reopen the vertical space competition (11.1) and real-placement degradation, and a transient modal console does not justify changing the geometry of all regions. The configuration and error warning lines above the bar remain untouched — that is where errors come from.

Accepted trade-off: the status bar disappears while typing. This matches `vim`'s command line, and the console closes in a single keystroke.

### D-b. Precedence lives in one place

`Snapshot::with_color_override` is the single point deciding between the console choice and the transcript choice. `Some(color)` overrides; `None` follows the transcript. In particular, `Some(SessionColor::Default)` — "I want the theme" — is **not** the same as `None` — "I want whatever the session chooses". Conflating the two would make an explicit user choice indistinguishable from not having chosen.

### D-c. Everything using `Role::Border` follows along

The session color resolves the entire `Role::Border` role via `Snapshot::color(role)`: outer border, dotted log rule, and scrollbar. Painting only the outer border would leave a green rule inside a pink border — the user would read that as a bug, and they would be right. No other role changes: model family, running state, error, and effort still come from the theme.

### D-d. `color auto` exists because the choice must be reversible

Without `auto`, overriding the color would be irreversible until restarting the panel. `auto` clears the override and the border goes back to following the transcript. It is the inverse of `D-b`: `default` chooses the theme, `auto` chooses not to choose.

### D-e. Rejected name in the console, `Unknown` only from the transcript

`SessionColor::Unknown` exists to preserve what the observed session wrote and the panel does not recognize — it never turns into another color, and the border stays on the theme. A mistyped name in the console is **rejected**: the console stays open, with the message and with the text preserved for correction. Accepting a typo as `Unknown` would hide the mistake behind valid behavior.

### D-f. The color as text in the status bar

Color is not a sole carrier of information (finding 16). The bar gains ` │ color <name>`, and ` │ color <name> (theme)` when the panel does not paint that name — stating only the name would lie about what is on screen. The field exists only when a color is in effect: without `/color` anywhere, it costs zero columns.

### D-g. No shortcuts while the console is open

Typed keys become text: `q` types a `q`. The exception is `Ctrl+C`, which exits from inside the console via the **same** exit path as the shortcut, with a single steady-state accounting. Mouse and resize events follow the normal path, so the divider keeps working while the console is open.

### Implementation breakdown

`console.rs` is pure (no terminal, no clock, no `crossterm`), like `divider.rs` and `keys.rs`: `step(console, key, ctrl) -> (console, effect)`. The loop only routes and applies the effect. Command parsing and row rendering stay on separate sides — the console does not know how to draw, and the layout does not know how to parse.

## Risks / Trade-offs

- **Trapping the user in the console** is the real risk: a command line that swallows `q` and has no obvious exit. Mitigated by four exits (`Esc`, empty `Enter`, empty `Backspace`, `Ctrl+C`) and by the line in the `?` help view.
- **Losing the status bar while typing** (D-a): accepted in exchange for not touching layout geometry.
- **Unbounded input growth** if a key gets stuck: capped at 80 graphemes.
- **Deleting by byte** would corrupt multi-byte characters: `Backspace` deletes by grapheme, matching how the rest of the panel measures text.

## Open Questions

None. The two decisions belonging to the user — follow the transcript, override via console, or both; and the RGB palette — were answered: **both sources**, with the console overriding, and Claude Code's RGB values.
