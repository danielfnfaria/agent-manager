## 1. Color name in domain

- [x] 1.1 In `domain/src/event.rs`, add `SessionColor::NAMES` and `name()`. Verify with a round-trip test: every name in the list parses to a known variant and returns the same name, and every known variant has its name in the list in enum order (an exhaustive `match` breaks compilation if a new variant is left out).

## 2. Pure console

- [x] 2.1 Create `app/src/tui/console.rs` with the pure reducer `step(console, key, ctrl)`: open, type, delete by **grapheme**, close, and execute. `Ctrl+C` exits from inside the console; `Esc`, `Enter` on an empty line, and `Backspace` on an empty line close it; input capped at 80 graphemes; any typed key clears the message from the previous attempt. Verify with tests for each closing key, the cap, and deleting a multi-byte character.
- [x] 2.2 Parse `color`: valid name, `default`, `auto`, missing argument, rejected name, and unknown command. Rejection keeps the console open **with the typed text preserved**, so the user can fix it instead of retyping. A name outside the list is rejected here and SHALL NOT become `Unknown` — `Unknown` exists for what the transcript brought, not for typos. Verify with an input/effect table, and with a test that the name list in the usage message comes from `SessionColor::NAMES`, not a copied literal.

## 3. Keyboard and terminal

- [x] 3.1 In `app/src/tui/keys.rs`, add `/` (`Action::OpenConsole`), `Key::Enter`, `Key::Backspace`, and the help line. Verify with the test that binds help and reducer together, and adjust the free-text test to skip `/` without weakening what it guarantees.
- [x] 3.2 In `app/src/tui/terminal.rs`, translate `KeyCode::Enter` and `KeyCode::Backspace`. Verify with a translation unit test.

## 4. Effective color and rendering

- [x] 4.1 In `app/src/tui/layout.rs`, carry the effective color into the snapshot with precedence in **a single place** (`with_color_override`, documenting that `Some(Default)` is a choice to return to the theme and is not the same as `None`, which follows the transcript) and resolve `Role::Border` through it via `Snapshot::color(role)`: outer border, log rule, and scrollbar move together so there is never a green rule inside a pink border. Verify with a test against the **rendered** frame (not just the struct): border and rule change together, and precedence is console > transcript > theme.
- [x] 4.2 Draw the console line over the status bar row and the color field in the bar (` │ color <name>`, with suffix ` (theme)` when the panel does not paint that name, because stating only the name would lie about what is on screen). The field exists only when a color is in effect, so the common case pays no width. Verify with a test that the five heights do not change when opening and closing the console, and with a test that the field appears only when there is a color.

## 5. Event loop

- [x] 5.1 In `app/src/tui/event_loop.rs`, route input to the console when open (mouse and resize keep following the existing path so the divider continues working), apply the override, and exit on `Ctrl+C` through the **same** exit path as `Action::Quit`, with a single steady-state accounting. Verify with event-loop tests: `q` with the console open does not quit, `Ctrl+C` quits, typing triggers a redraw.

## 6. Wrap-up

- [x] 6.1 Update the key table in `README.md` with `/` and the console paragraph.
- [x] 6.2 Real terminal verification (pty) with the `--release` binary: `/` opens the command line, `q` while open types a `q` instead of quitting, and `color pink` closes the console, paints the border in `rgb(196,102,134)`, and makes the status bar say `color pink`. Verify with the captured screen recorded.
- [x] 6.3 Final verification: `cargo test --workspace` (34 suites, 343 passed, 1 ignored), `./scripts/lint.sh` clean, `cargo fmt --all --check` clean, and `openspec validate add-panel-command-console --strict` valid.
