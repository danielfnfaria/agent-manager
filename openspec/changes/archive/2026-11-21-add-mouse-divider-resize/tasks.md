## 1. Mouse capture in the terminal lifecycle

- [x] 1.1 Enable mouse capture on entry and disable it on the same restoration path in `app/src/tui/terminal.rs`, covering `q`, Ctrl-C as a key, SIGINT/SIGTERM, and panic. Verify with a unit test of the entry and exit sequences.
- [x] 1.2 Extend `app/tests/tui_binary_pty.rs` to assert that the sequence disabling mouse capture is emitted on every exit path from 1.1. Verify with `cargo test --test tui_binary_pty` passing.

## 2. Divider geometry

- [x] 2.1 Create `app/src/tui/divider.rs` with pure geometry: chosen height, effective height clamped against minimums (three rows for the graph and three for the log), and conversion from cursor row to height. Verify with tests for dragging up, dragging down, both bounds, and degenerate area values.
- [x] 2.2 Ensure the chosen height is stored intact and the effective height is derived per frame. Verify with a test shrinking and restoring the terminal that recovers the chosen value, and with a test showing there is no proportional scaling.

## 3. Event loop and shortcuts

- [x] 3.1 In `app/src/tui/event_loop.rs`, handle mouse events (start, drag, end) and coalesce them into at most one redraw per frame. Verify with a test injecting a drag burst and counting a single draw in the frame.
- [x] 3.2 In `app/src/tui/keys.rs`, add shortcuts to move the divider up and down and the corresponding line in the help view. Verify with the test that ties help and reducer together and with a test of keyboard bounds.

## 4. Integration

- [x] 4.1 In `app/src/tui/layout.rs`, accept the effective graph height and pass it to the existing placer without capacity estimation, and draw the divider at the resulting height. Verify with a test that the new height changes how many nodes fit and the hidden-agents indicator, and with existing degradation tests unchanged.
- [x] 4.2 Final verification: `cargo test --workspace`, `cargo clippy --workspace`, and `openspec validate add-mouse-divider-resize --strict`; confirm `domain/` imports neither ratatui nor crossterm and that there are no new configuration keys.
