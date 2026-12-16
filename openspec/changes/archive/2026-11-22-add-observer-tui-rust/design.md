## Context

Motivation and scope: see `proposal.md`. Contract: `openspec/specs/observer-tui/spec.md` (33 scenarios) and `openspec/specs/theme-config/spec.md` (10), plus the two `observer-tui` additions listed in the proposal (frame rate and CPU indicator). Inherited pitfalls: `docs/FINDINGS.md` (findings 8, 10 through 16, and 18 apply here). Numbers: `docs/PERFORMANCE.md`. Data-layer decisions, which this change **does not reopen**: `openspec/changes/port-session-source-to-rust/design.md`.

Facts shaping the design:

- The data layer is ready and measured: `domain/` (`chrono` as the sole dependency; `clippy.toml` rejects `std::fs::*`, `SystemTime::now`, and `Instant::now`) and `app/` (discovery, incremental reader, translation, `Observer`, `Poller`, headless, `cpu.rs` using `libc::getrusage`).
- What the screen consumes already exists: `Observer::tree(now)` returns `Tree` with `AgentView` (state, description, model, depth, parent, `inferred_parent`), `Counts` by state, and `live_paths()` / `closed_ancestors_on_path()` (pass-through node); `Log::entries()` in order; token totals and `busy(now)`; `Observer::failures()`.
- `Log` has a **monotonic revision counter** (`Log::revision()`), incremented on every insertion, including out-of-order insertions when the log is full, and on `discard_origin`. That is the signal that killed finding 8. See the caveat in D2: it covers the log, not the entire state.
- The current `main.rs` is scaffolding: one line of text per poll cycle, manual `USAGE`, binary named `app`.
- Project state: neither `ratatui` nor `crossterm` is in `Cargo.toml` yet; this change adds them **only to `app/`**.

Reference measurement (Python/Textual, 36 sub-agents, 1,000-entry log, 200 ms polling, 10 s window, process CPU over wall-clock time, percentage of **one** core): entire application **~11%**; reading **0.87%**; rendering **~10%**. 5 s profile: **191,325** cell-width measurements (~38k/s), 24,999 `str.translate` calls, ~6,000-cell canvas rebuilt **8 times per second**. In Rust, measured: data layer **0.41%** on a real session and **0.63%** on the synthetic 36-agent fixture.

## Goals / Non-Goals

**Goals:**

- Hit the target of **< 3% of one core for the entire application**, under the conditions in `PERFORMANCE.md`. That leaves ~2.4 percentage points after reading (0.63%), which is the entire rendering budget.
- Make the 43 UI scenarios **verifiable without a terminal**, for the same reason the 28 `session-source` scenarios are verifiable without `~/.claude` (D4).
- Make the inherited UI defects (8, 10 through 16) unrepresentable or mechanically testable.
- Ensure the terminal returns to its previous state on any exit path, including a panic (D9).

**Non-Goals:**

- Changing the data layer, `domain/`, or decisions D1 through D11 from the previous change. `domain/` does not learn about terminals, colors, or widths.
- Prompt input, mouse support, in-screen session selection, or any way to send input to the observed session.
- Tree scrolling; the spec mandates **degrading and indicating hidden agents**, not scrolling.
- Abstracting the terminal behind a trait: layout testing is a pure function (D4), and the library's own `TestBackend` covers output. No `dyn` (same reason as the previous D2).
- Measuring outside the `PERFORMANCE.md` methodology; numbers obtained with a different method do not count.

## Decisions

### D1 — `ratatui` is immediate mode, which rewrites the lesson from `PERFORMANCE.md`

Python lesson 2 is "do not rebuild the canvas every frame." In `ratatui`, the model **is** to rebuild the entire buffer on every `draw` and **diff it against the previous one**, writing only the changed cells to the terminal. Python's ~10 percentage points came from Textual's architecture — per-card CSS resolution, widget tree, `str.translate`, character-by-character width measurement — not from the act of rebuilding. The "incremental redraw" requested in the README **is already what the library does**, one layer down, and there is nothing extra to implement to get it.

The real levers, therefore, are three: **when to call `draw`** (D2), **the frame rate** (D3), and **the cost of measuring width** (D5). Any other "optimization" is speculative and stays out until measurement calls for it.

*Alternatives*: (a) maintaining a custom canvas with manual diffing — rejected, duplicates what the library does and reintroduces the finding 8 bug class; (b) another retained-mode library — rejected, the stack is already fixed in `config.yaml` and the retained model was the root cause of the cost.

*Performance* — before: ~10% (Python, ~6,000-cell rebuilds at 8 Hz with ~38k width measurements/s). After, target: rendering ≤ ~2.4 percentage points, total < 3%. Measurement: see D11.

### D2 — Draw only when `changed || animation tick`

The event loop (D9) only calls `terminal.draw` if one of three things is true: the state changed, the terminal was resized or a key altered the view, or an **animation tick** is due. The change flag is the data layer's **monotonic revision counter**. The `(count, last entry)` signature is precisely what **does not** work (finding 8: does not change when the log is full and an entry is inserted in the middle).

Because the spec requires motion **only while the session is busy** (root node and running nodes sharing the same indication, static when idle), the animation tick only exists while the session is busy. **An idle panel draws almost nothing** — only on a real change, resize, or key press. This is the primary structural savings: the most common case of a monitor left open costs near zero beyond polling.

**Caveat to resolve in implementation, not left to chance.** The existing counter belongs to `Log`. The screen also depends on things that do not pass through the log: token totals, agent mtimes/meta, read warnings, and above all **time-derived state** (D4 of the previous change: `state = f(observation, now, timeout)`). An agent crosses the staleness interval **without a single byte hitting disk**, so no data counter increments. Decision: `Observer` gets **its own monotonic revision, incremented by `refresh` whenever the poll brought anything** (the log revision feeds into it rather than replacing it as a signature), and **time-based transitions** are covered by comparing the cheap tuple `(Counts, busy)` on each poll tick — two integer comparisons, not a content signature. If the tuple changes, it counts as a change. This is an addition to `app/`, not `domain/`.

*Alternative*: always drawing at a fixed frame rate. Rejected: that behavior cost 10 percentage points, and an idle panel would pay for nothing.

*Performance* — before: 8 unconditional rebuilds/s (Python). After: 0 draws/s when the session is idle with no changes; ≤ frame rate (D3) when busy. Measurement: CPU per regime (idle, busy with no data changes, busy with activity) on the 36-agent fixture; count `draw` calls per second with a counter in the loop.

### D3 — Fixed, configurable frame rate; default of 4 frames/s, to be confirmed by measurement

Delta of `observer-tui` already planned in the proposal: the rate is a **declared and adjustable** value, not a hidden constant. It lives in the `observer-tui` configuration (English key, D10), not in `theme-config`. Python's 8 frames/s was chosen without measuring; here the default is **4 frames/s, as declared by the `observer-tui` delta** (the spec is the source of truth), and the final measurement **confirms** that number against the < 3% target instead of picking it (Open Questions). 4 frames/s costs half as much as 8 and should feel just as fluid for a connector pulse; that is what the curve below needs to show.

**The rate caps animation, not the latency with which a state change reaches the screen.** The `observer-tui` delta is explicit: *"It SHALL NOT limit the latency with which a state change reaches the screen: an observed change SHALL be drawn without waiting for the next animation frame."* An earlier version of this D3 said that data-change `draw`s were capped by the same rate — that **contradicted the spec** and was corrected here; the spec is the contract.

Thus there are two frame sources, with different rules:

| Frame source | When it draws |
| --- | --- |
| **state change** (revision changed, terminal resized) | **immediately**, at most once per poll cycle (200 ms), without waiting for the tick |
| **animation** (connector pulse, running indicator) | at the declared rate, and only while the session is busy |

The natural ceiling of the first case is polling itself: state does not change more than 5 times per second because it is not read more often than that. So "drawing without waiting for the animation frame" is not an unbounded cost — it is at worst 5 frames/s, and only when there is a genuine change.

The minimum acceptable rate is 1 frame/s; below that, the value is rejected when reading configuration, with a warning, like other invalid values.

*Performance* — before: fixed 8 Hz, unmeasured. After: CPU × rate curve (1, 2, 4, 8, 15 Hz) measured on the 36-agent fixture, busy; 4 is the declared default; the curve confirms that at 4, motion still reads as smooth and total CPU stays comfortably < 3%. If it does not confirm, the value goes back to the user as a spec delta rather than being changed here.

### D4 — Layout as a pure function `f(state, width, height) -> frame`

Every decision about **what goes where** is a pure function taking an immutable snapshot (`Tree`, log entries, counts, tokens, warnings, view flags, resolved theme, injected `now` timestamp) and the area, and returning a **frame**: positioned rectangles and content, without touching `ratatui::Frame`. Drawing itself is a thin translation from the frame to widgets. The function reads neither disk, clock, nor terminal.

This is what makes the 43 scenarios verifiable: each becomes a test that constructs state, picks an area, and asserts on the frame (text present, hidden count, four-line floor, connector ending in a vertically centered arrow). This is complemented by `TestBackend` tests for integration and real fixtures for the data path. Same philosophy as D1/D2 from the previous change: test the real thing, without mocks.

*Alternative*: computing layout inside widget `render` methods. Rejected: only testable via a simulated terminal and mixes decision logic with painting, which is how Python ended up with its estimate disagreeing with the drawing (finding 10).

### D5 — Cell width, with an ASCII fast path decided once per string

Measuring cell by cell is necessary for emoji and CJK (finding 12) and was Python's single most expensive operation (191,325 measurements in 5 s). Rule: for every string to draw, **one `is_ascii()` check**; if ASCII, width is byte `len()` and truncating/abbreviating is direct indexing; only when a non-ASCII character is present does it take the expensive grapheme path (`unicode-width`, already pulled in by `ratatui`). The decision is **per string**, not per character, and also applies to abbreviating descriptions and wrapping titles. The measured result can be stored alongside the string in the log snapshot, which is repeated every frame.

*Alternative*: always measuring by cell. Rejected: direct cause of the profile number. *Alternative 2*: never measuring. Rejected: overflows borders on emoji and CJK, finding 12.

*Performance* — before: 191,325 width measurements in 5 s (~38k/s), Python. After, target: expensive-path measurements near zero on a typical transcript (nearly all ASCII), and cost proportional to non-ASCII content. Measurement: counter of strings entering the expensive path per second, on an ASCII fixture and an emoji/CJK fixture; plus a test verifying that the fast-path width matches the expensive path for ASCII inputs.

### D6 — Degradation by real placement, not estimation

Findings 10 and 11. The renderer **actually lays out each candidate stage** and **counts hidden agents**. The stages, in spec order: full node (two lines) → drop name line → abbreviated description only → **mark** per agent (no box, no text) → hide agents. For each candidate, the placer runs the full layout in the available space and returns `(hidden, stage)`; the one that **hides the fewest** wins. On ties, the rule depends on whether anything is hidden, and the spec decides: it requires that *"only after this last step SHALL the system stop displaying agents."* Therefore, **tie with zero hidden → the least degraded** (shows more information for the same price); **tie with hidden > 0 → the mark**, because hiding an agent before exhausting the mark step violates the spec, even if a less-degraded stage hides the same number. Never a height calculation that picks a stage and is later contradicted by placement.

**Property to guarantee for any layout:** if any running agent is hidden, then **there is no room for one more node** — never free lines alongside something hidden. When truncation is unavoidable, it **fits whatever nodes still fit** instead of dropping the next sibling's entire branch (the cause of finding 11). The spec also requires showing the levels closest to the root (narrow terminal / tree larger than the screen) and having the indicator report **how many** were left out.

Vertical priority: the log shrinks down to its **four-line** floor before the tree loses space; the tree is never collapsed for lack of height. The tree block's height comes from placement, not a formula.

Natural candidate for **`proptest`** (the only new dev-dependency planned): for generated states and areas, `hidden > 0 ⟹ no room for one more node` and `chosen stage hides ≤ any less-degraded stage`. The spec scenarios cover the examples; the property covers the rest of the space.

*Alternative*: estimating the stage by line count and placing once. Rejected: that is literally finding 10.

*Performance*: laying out up to 5 stages is a per-frame cost, not per-second, and only runs when D2 requests a draw (and the tree snapshot does not change between two animation frames, so the result can be reused). *Before*: no measured equivalent in Python. *After*: layout time per frame with 36 agents, in µs, measured in a test; fits inside the rendering budget (D11).

### D7 — Block height accounts for title wrapping

Finding 13: computing node height without accounting for wrapping caused state and gauges to disappear on long-title cards. Here a node has at most two lines by spec, so the rule becomes: **the description is abbreviated to fit on one line within the node width**, and width uses D5's measurement. The height reserved by D6's placer is the **final** height, after abbreviation, never that of unmeasured text. Test: 60+ character description and long model name ⇒ agent name and color square remain present when there is room ("Compact node" scenario).

### D8 — One color vocabulary; tolerant parsing; color never alone

**Vocabulary.** Finding 15 arose from two vocabularies in Python. `ratatui` has a single `Color`, so that bug class nearly vanishes. What remains is TOML parsing (`theme-config`), which must accept uppercase (`"Red"`), whitespace (`" blue "`), and short hex (`#fff`) in addition to long hex (`#ffffff`), and **fail without crashing**: invalid value ⇒ that color falls back to the terminal's color and adds a warning **identifying the field** ("Invalid color" scenario). A single function parses text into `Color`; both validation and rendering call it, so validation and rendering cannot diverge.

**Inherited default.** Without a theme, colors are the terminal **reset** (`Color::Reset`, including background), not a custom palette. Partial theme: every undeclared color remains reset. Missing active theme, malformed TOML, and unreadable file produce a one-line warning and fall back to the terminal theme; a missing file produces no warning.

**Color never alone (finding 16).** Every meaning carried by color also exists in text: model (family name), state (text on the node, including interrupted and unknown), log actor (name), per-family legend using the same color as the graph and log. **Only documented exception:** the last degradation step (D6), where each agent becomes a colored mark; there, identification remains in the log and counts remain in the footer. Colorless terminal or disabled color: content remains legible ("Colorless terminal" scenario); the pass-through node is distinguished by **shape** (box style), not just shade.

*Alternative*: a built-in default palette. Rejected: the spec mandates inheritance, and an imposed palette breaks light backgrounds.

### D9 — Own event loop, no detached timer; terminal restored even on panic

Finding 14: Python's tick kept querying already-removed widgets and failed intermittently in ~12% of runs (0 in 40 after the fix). A **single loop owning the terminal** does not have this failure mode: on each iteration it waits for key/resize via `poll` with a timeout equal to the next deadline (next poll or next animation tick), refreshes `Observer`, decides via D2, and draws. No timer outlives the screen, and no second thread touches drawing state. Polling stays in the existing `Poller`; if it runs on its own thread, it only **sends poll rounds** over a channel and never touches the terminal.

**Restoration.** Entering the alternate screen and raw mode is a global side effect, so exit must undo it **on every path**: normal exit (quit shortcut, exit code 0), propagated read error, and **panic**. Mechanism: a `Drop` guard that restores the terminal, plus a `panic hook` that restores **before** printing the message so the backtrace does not print inside the alternate screen or leave the terminal in raw mode. Test: a forced panic yields a restored terminal and exit code ≠ 0.

The spec also requires that read errors, unrecognized lines, and loss of the observed file appear **in the UI** (status bar with counter; session-unavailable message preserving the last state) without crashing or printing a backtrace. The loop treats these failures as drawable state, never as an `Err` that terminates it.

### D10 — English TOML keys and where each setting lives

Closes the open question from the original project (which had picked Portuguese): **English keys** (`theme`, `themes`, `frame_rate`, and role colors). Each capability declares its own settings: frame rate belongs to `observer-tui`; staleness interval stays in `session-source`; colors and active theme belong to `theme-config`. There is a single file (`<config>/agent-monitor/config.toml`, using `XDG_CONFIG_HOME` when set and non-empty). Unknown fields produce a warning, not a fatal error. File reading and `toml` stay in `app/`, where they already live.

### D11 — CPU measurement: before and after for every performance decision

Project rule (`config.yaml`, `rules.design`): every performance decision cites the Python number, the already-measured Rust number, and how it will be measured afterward.

Single methodology, from `PERFORMANCE.md` and already in use: process CPU over wall-clock time, as % of **one** core, `libc::getrusage` (`ru_utime` + `ru_stime`, `app/src/cpu.rs`), **36 sub-agents**, **200 ms** polling, **10 s** window.

| Decision | Before (Python / Rust measured) | Target | How to measure after |
| --- | --- | --- | --- |
| Entire application | Python ~**11%**; Rust data-only 0.41% (real session), 0.63% (36 agents) | **< 3%** | binary with TUI on the 36-agent fixture, 10 s, `getrusage`; also the title-bar indicator |
| Rendering (D1) | Python ~**10%**; Rust: not yet measured | ≲ **2.4 points** (budget = 3 − 0.63) | total CPU minus isolated data-layer CPU, same window |
| `draw` only on change or tick (D2) | 8 unconditional draws/s | **0 draws/s** idle; ≈ 0 extra CPU when idle | `draw`/s counter and CPU across idle, busy without data, and busy with activity |
| Frame rate (D3) | 8 Hz unmeasured | 4 Hz declared in spec, confirmed by curve | CPU for 1, 2, 4, 8, 15 Hz, busy regime; confirm 4 Hz remains smooth with total < 3%; otherwise return value as spec delta |
| ASCII fast path (D5) | **191,325** width measurements in 5 s (~38k/s) | expensive path ≈ 0 on ASCII text | counter of strings entering expensive path per second, ASCII and emoji/CJK fixtures |
| Laying out candidate stages (D6) | no equivalent | µs per frame, inside rendering budget | layout microbenchmark with 36 agents |
| Reading (unchanged, 0.87% → 0.41–0.63%) | Python 0.87% | no regression | existing headless mode, before and after adding TUI |

Two methodology caveats. First, Python's ~11% **must be re-verified** before being used as justification (note in `PERFORMANCE.md`; already a pending item from the previous change). Second, the "after" number only counts if measured **in a real terminal**, not `TestBackend`, because writing bytes to the emulator is part of the cost. Measurement is a design decision of this change, and **delivering the number is an acceptance criterion**, not a promise.

## Risks / Trade-offs

- **ANSI palette where blue and magenta look similar** → color is never the sole carrier (D8): family and state exist in text, and the legend names them. The last-step exception is accepted and documented.
- **Colorless terminal** → text suffices; pass-through node is distinguished by shape, not shade. Verify with `NO_COLOR` and with the theme all reset.
- **Theme inheritance can only be verified in a real terminal (finding 18)** → headless capture resolves colors using the library's palette rather than the emulator's, which was the **only** task left open in the original project for that reason. Automated visual verification is not promised: the theme task declares **manual** verification in a light-background and dark-background terminal, with observable behavior (legible text, emulator background preserved, palette change reflected without editing config). `TestBackend` proves the style is `Reset`, not that the output is legible.
- **Deep nesting in a narrow terminal** → the tree shows the columns closest to the root and counts hidden agents (D6); node width shrinks with the screen. Property testing covers narrow widths, including narrower than a single column.
- **Change flag missing an event** → D2: log revision does not cover the full state or time-based transitions. Mitigation: `Observer`'s own revision plus the `(Counts, busy)` tuple; test that an agent going stale with no new bytes triggers a redraw.
- **Panic leaving the terminal in raw mode** → `Drop` guard plus `panic hook` (D9), with tests.
- **Measuring in `TestBackend` underestimating real cost** → the official number is measured in a real terminal (D11).
- **Too-low frame rate feeling sluggish** → 1 frame/s floor imposed by the spec (≤ 1 s for a new event) and measured curve to confirm the spec's 4 frames/s default (D3); if unconfirmed, the value goes back as a spec delta.
- **Accepted trade-off**: rebuilding the full buffer on every `draw` costs more than hand-updating cells, in exchange for a model with no screen state to go stale. Measurement decides whether the price fits; D2 reduces how often it is paid.

## Migration Plan

No migration: project has no users or persisted data, and the Python dashboard remains as the CPU reference. Execution order:

1. Baseline commit (finding 19) before any regression test.
2. Add `ratatui` and `crossterm` to `app/` (and `proptest` as a dev-dependency). `domain/` does not change; confirm via `Cargo.toml` and `clippy` that it remains free of them.
3. Theme and config: color parsing, resolution with warnings, file discovery (`theme-config` scenarios).
4. Pure layout (D4, D6, D7) with scenarios and the hidden-agents property.
5. Drawing and event loop (D2, D3, D9): terminal guard, shortcuts, pausable scrolling, conditional `draw`, `Observer` revision.
6. Real CLI: dashboard as main command, headless as an option, `--help`; rename binary and update the four tests using `CARGO_BIN_EXE_app`.
7. CPU measurement per D11, in a real terminal, recording "before/after" in this change.
8. Manual verification of theme inheritance in light and dark terminals (finding 18).

Rollback: revert to the baseline commit; the data layer and headless mode continue working standalone because the TUI only consumes what already exists.

## Open Questions

- **Confirm 4 frames/s as the default frame rate.** The value is declared in the spec; it remains to **confirm it against the < 3% target** (D3, D11) via the CPU × rate curve on the 36-agent fixture. If measurement does not support 4, changing the default requires a spec delta rather than a local decision.
- **Binary name.** Currently `app`, which is poor; four tests use `CARGO_BIN_EXE_app`. **Resolved:** the user confirmed `agent-monitor` on 2026-11-21, and the spec's config directory matches (`<config>/agent-monitor/config.toml`). Tests use `CARGO_BIN_EXE_agent-monitor`. No behavior change.
- **How `Observer` exposes the overall revision** (D2): a new counter on `Observer` or combining revisions from `Log`, fold, and nodes. Implementation detail within the decision already made.
- **Re-verify Python's ~11%** before using it as justification. If it is already near 3%, the port is an architectural choice rather than a performance one; it does not change this design.
