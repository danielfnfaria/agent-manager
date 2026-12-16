## Context

See `proposal.md` for the motivation. Today the graph height is a pure function of state and area (D4 of `add-observer-tui-rust`); tree degradation uses real placement and never estimation (D6, finding 10); drawing follows the declared frame rate (D3) and only happens when something changed (D2). Terminal restoration on every exit lives in `app/src/tui/terminal.rs` and is tested by `app/tests/tui_binary_pty.rs`. The dotted rule is task 18.3 of that change.

## Goals / Non-Goals

**Goals:**
- Adjust the divider via mouse and keyboard, with no perceptible CPU cost.
- Never leave the terminal with mouse capture enabled.

**Non-Goals:**
- Persisting the position (not even in `config.toml`): it applies only to the current run.
- Proportional resizing, adjusting widths, or resizing other regions.

## Decisions

### D-a. Mouse capture tied to the terminal lifecycle
Enabled together with the alternate screen and raw mode, and disabled through the same restoration path that already covers `q`, Ctrl-C as a key, SIGINT/SIGTERM, and panic. There is no second restoration point. The existing PTY test gains an assertion that the sequence disabling mouse capture is emitted on every one of those paths. *Alternative*: do not capture the mouse and use keyboard only; rejected, the request is to drag.

### D-b. Dragging changes the graph height
State stores the **chosen graph height**; the log takes the rest. A drag starting on the divider row and moving up or down sets the new height from the cursor row. Both regions have a minimum height and the value is clamped between them. Log minimum: the four-row floor already specified. Graph minimum: a single constant in `divider.rs`, sufficient for the root and the hidden-agents indicator (value in Open Questions).

### D-c. Absolute height, remembered, clamped
The **chosen** value is stored unmodified; the **effective** value is derived from it each frame by clamping against the minimums of the current area. Shrinking the window therefore clamps the effective height, and returning to the original size restores the chosen height. It is not proportional. *Alternative*: store a fraction of the screen; rejected, it changes the graph height on every resize without the user asking.

### D-d. Keyboard
There is a shortcut to move the divider up and down in row steps, going through the same clamp and the same state as the mouse. It enters the single list of shortcuts in `keys.rs`, which feeds the help view, so the existing test that ties help and reducer together covers it too.

### D-e. Drag coalescing
Drag events arrive in bursts. The loop keeps only the latest point and marks the view dirty; redrawing happens at most once per frame, within the already declared frame rate. No drawing per event. Without dragging and without changes, redraws remain zero. *Alternative*: draw on every event; rejected, it breaks the project's CPU budget.

### D-f. No persistence
In-memory state only. No new configuration keys.

### D-g. Real placement
The effective graph height enters the layout as an input. How many nodes fit is decided by the existing placer (candidate stages, actually placing them), and the hidden-agents indicator comes from that result. No new capacity math. When the chosen height is smaller than needed, the tree degrades through the already specified steps; the tree's priority over the log applies to the **automatic** height, and the user's explicit choice takes precedence over it.

### Implementation breakdown
`terminal.rs` + `tui_binary_pty.rs` (capture); `divider.rs` (pure geometry and clamp), `event_loop.rs` (mouse, coalescing), `keys.rs` (keyboard); integration in `layout.rs` as a separate task.

## Risks / Trade-offs

- [Leaked mouse capture leaves the terminal printing escape sequences on every movement] → single restoration path, PTY-tested across all exits, including panics and signals.
- [Drag burst exceeds the frame rate] → coalescing (D-e), verified by counting draws per second during a simulated drag.
- [User accidentally hides the graph or the log] → minimums on both regions and a symmetric keyboard shortcut.
- [Terminals without mouse support] → keyboard remains complete (D-d).
- [User's choice may leave agents hidden] → the hidden-agents indicator remains present, computed via real placement.

## Open Questions

- Exact numeric value for the graph minimum height and shortcut keys: defined during implementation (`divider.rs`, `keys.rs`), without affecting spec or tasks.
