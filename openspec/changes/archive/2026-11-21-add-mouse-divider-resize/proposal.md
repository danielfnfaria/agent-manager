## Why

On a large screen, the graph height is computed automatically and the log gets the rest; the user has no way to give more room to one or the other. The divider (dotted rule, task 18.3 of `add-observer-tui-rust`) already separates the two regions and is the natural handle to adjust that split by dragging it with the mouse.

## What Changes

- The divider between the graph and the log can now be **dragged with the mouse**, up or down. Dragging changes the graph height; the log gets the rest.
- Both regions have a **minimum height**; the divider does not cross it. The log minimum remains the four-row floor already specified.
- **Keyboard equivalent** for moving the divider: the mouse is not the only path. The shortcut is included in the help view.
- On **terminal resize**, the graph keeps the chosen absolute height, simply clamped against the new minimums. The chosen height is remembered: shrinking the window and returning to the original size restores the adjustment.
- **Mouse capture** is enabled only while the panel is running and disabled on every exit (`q`, Ctrl-C as a key, external SIGINT/SIGTERM, panic), within the existing terminal restoration guarantee.
- Drag events are **coalesced**: at most one redraw per frame, without exceeding the declared frame rate.
- Tree degradation continues to rely on **real placement** (finding 10): the new graph height goes through the existing placer.
- **Out of scope**: persisting the divider position. It applies only to the current run and does not become a configuration key.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `observer-tui`: modifies "Screen composition" (the divider becomes an explicit region), "Keyboard shortcuts" (divider movement shortcut), and "Small terminal behavior" (user-chosen height, minimums, and resizing); adds "User-adjustable divider" (dragging, keyboard, coalescing, and terminal restoration).

## Impact

- `app/src/tui/terminal.rs` and `app/tests/tui_binary_pty.rs`: mouse capture lifecycle and restoration test across all exits.
- `app/src/tui/divider.rs` (new): pure geometry and clamping. `app/src/tui/event_loop.rs`: mouse events and coalescing. `app/src/tui/keys.rs`: keyboard shortcut and help line.
- `app/src/tui/layout.rs`: integrating the chosen height into the layout (pending integration task).
- `domain/` does not change. No new dependencies; no new configuration keys.
- Main risk: leaking mouse capture leaves the terminal spitting escape sequences on every movement.
