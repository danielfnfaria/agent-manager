## Why

The `port-session-source-to-rust` change delivered the data layer: session discovery,
incremental reading, translation, derived agent state, tree, tokens, and log — all
verified against the 28 scenarios in `session-source`, and measured at **0.41% of one core**
observing a real session, compared to Python's 0.87%.

However, it draws nothing. Today the binary prints one line of text per poll round, and
running `./app` with no arguments outputs a single line. **The project exists to be a
dashboard**, and the UI specs have been written and validated since before the port:
`observer-tui` (33 scenarios) and `theme-config` (10). This change implements them.

This is also where the performance budget closes. In the Python project, **~10 of the ~11
CPU points were in rendering**, not reading — the **< 3% target for the entire application**
can only be verified once there is something to render.

## What Changes

- **TUI in `ratatui` + `crossterm`**, in a crate or module inside `app/`; `domain/` remains
  pure, with no knowledge of terminals.
- **Screen composition**: main session node, running-agents tree, log panel, and footer with
  status bar.
- **Horizontal tree** with one column per delegation level, connectors, pass-through node
  for closed ancestors, and **staged degradation** — shrink the node, then reduce to a
  mark, and only then hide agents.
- **Resolved theme from configuration**, defaulting to inheriting from the terminal;
  `theme-config` defines where the file lives and guarantees a bad file never crashes
  observation.
- **On-demand drawing**: `draw` when state changed or when animation requests a frame.
  When the session is idle the indicator is static, so an idle panel draws almost nothing.
- **CPU measurement right in the title bar**, using the same method already implemented
  (`libc::getrusage`), so the cost stays visible during use.
- **Real CLI**, replacing the scaffolding: the main command opens the dashboard, headless
  mode becomes an option, and `--help` is added.
- **Out of scope**: no changes to the data layer beyond what the UI requires.

## Capabilities

### New Capabilities

None. Both UI capabilities already exist and serve as the acceptance criteria.

### Modified Capabilities

- `observer-tui`: two additions that currently do not exist in any spec.
  1. **Fixed, configurable frame rate.** The spec requires motion while the session is
     busy and a static indicator when idle, but does not state at what pace. In the Python
     project, 8 frames per second was chosen **without measuring**, and rendering became 10
     of the 11 CPU points. The rate must be a declared, adjustable value, not a hidden
     constant in the code.
  2. **CPU indicator for the observer itself.** `PERFORMANCE.md` describes this indicator as
     existing in the original project and as the reason cost stayed always in view — yet
     none of the three specs mentions it. A monitor that observes agents must prove it is
     cheap.

- `theme-config`: no changes expected. If the config reader needs to host the frame rate,
  the file-location requirement might need adjustment; the decision recorded during
  exploration is that **each capability declares its own settings** — the staleness interval
  already lives in `session-source` — so the frame rate belongs to `observer-tui`.

## Impact

- **New**: `ratatui` and `crossterm` in `app/`, plus `proptest` as a **dev-dependency** (the
  degradation property — "if anything is hidden, there is no room for one more" — is the test
  that catches findings 10 and 11); layout, drawing, and theme modules.
- **Unchanged**: `domain/` keeps `chrono` as its sole dependency and has no access to
  terminal, disk, or clock. Dependency direction remains enforced by `Cargo.toml`.
- **Replaced**: the temporary CLI in `main.rs`; the four tests using `CARGO_BIN_EXE_app`
  follow along. The binary gets a proper name instead of `app`.
- **Performance**: this is the change that closes the < 3% target for the entire
  application, using the same measurement methodology already in place.
- **Verification**: theme inheritance **can only be verified by running in a real terminal**
  (finding 18); headless capture resolves colors with the library's palette rather than the
  emulator's.
