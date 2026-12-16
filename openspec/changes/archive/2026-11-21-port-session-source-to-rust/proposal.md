## Why

This directory holds the contract (3 capabilities, 21 requirements, 71 scenarios), the fixtures,
and the 19 pitfalls already uncovered — and not a single line of code. The port exists for two
reasons, and the second is the stronger one:

1. **Single binary, no runtime.** A session observer installed as one file.
2. **Six of the 19 findings stop being regression tests and become representation choices.**
   Derived instead of accumulated agent state makes findings 1, 2, and 3 unrepresentable;
   `DateTime<Utc>` turns finding 4 into a compile error; the TUI's own event loop eliminates the
   timer from finding 14; a revision counter kills finding 8. It is not "the same panel, faster":
   it is the same behavior with an entire class of bugs removed from the state space.

Performance enters as a **measured result**, not a premise: the Python figure (~11% of one core,
of which 0.87% is reading) is the comparison point, and this change establishes measurement on the
Rust side using the same method.

This is the first of two or three changes. It covers all of `session-source`, **without a
terminal** — the capability where 12 of the 19 findings live and which the 10 fixtures already
cover. The TUI, tree, and theme come next.

## What Changes

- **Cargo workspace with two crates**, and dependency direction as a fact of `Cargo.toml`:
  `core/` (deps: `std`, `chrono`) cannot name `ratatui`, `serde_json`, or touch the filesystem;
  `app/` depends on `core` and concentrates the adapters.
- **Anti-corruption layer**: transcript line → event from a dedicated eight-event vocabulary. No
  downstream consumer sees raw lines. This is what `PLATFORM.md` demands because the format is
  internal and changes between versions.
- **Derived agent state, not accumulated**: `f(meta_snapshot, transcript_mtime, meta_mtime, now,
  staleness_interval) → state`. Pure, stateless function recomputed every round.
- **Node identity from disk**: the key is the `<id>` from the filename `agent-<id>.jsonl`
  (667/667 in measurements), never `toolUseId` (666/667). The `Agent` event only enriches the node
  with parentage; it does not create a node.
- **Boundary between deriving and accumulating**: derive from what is rewritten (`meta.json`),
  accumulate only over what is append-only (`.jsonl`). Tokens, log, unrecognized-line counter, and
  open/closed turn are folded; agent state, parentage, and counts are derived.
- **Incremental reading by polling at 200 ms**, retaining incomplete trailing lines and restarting
  from the beginning when the file shrinks or is replaced. Measurement of the original shows
  reading costs under 1% of one core; `notify` does not pay for itself.
- **Headless CPU measurement**, using the same method as Python (process CPU over wall time,
  percentage of one core), against a fixture with many agents.
- **Baseline commit** before any regression test (finding 19): there is currently no git
  repository, and without it no test can prove it failed beforehand.
- **Excluded from this change**: TUI, agent tree, theme, frame rate, and on-screen CPU indicator.
  Frame rate and CPU indicator do not exist in any spec today and will be a delta on `observer-tui`
  in the TUI change.

## Capabilities

### New Capabilities

None. The three capabilities already exist and are the acceptance criteria for this change.

### Modified Capabilities

- `session-source`: a sub-agent's **liveness signal** becomes the more recent of its transcript
  mtime and its `meta.json` mtime, rather than the transcript mtime alone.

  Today the spec contradicts itself on the resumed-agent case: the requirement "Sub-agents as
  observable nodes" states that an agent without a completion record whose transcript has been cold
  for longer than the staleness interval must become **unknown**, whereas "Derived session state"
  states that an agent whose meta stops recording completion must return to **running**. A resumed
  agent satisfies both: Claude Code rewrites `meta.json` without the completion key while the agent
  has not yet written to its transcript. `PLATFORM.md` (pitfall #2) already notes that rewriting
  meta is itself a liveness signal; the spec did not say so.

  The delta makes the liveness signal explicit and resolves the conflict without changing any of
  the four states or the five-minute default.

## Impact

- **New**: workspace `Cargo.toml`, `core/`, `app/`, and the project git repository.
- **Dependencies**: `chrono` in the core; `serde`/`serde_json`, `toml`, and `libc` in the adapters.
  No CPU-metrics crate: `std` does not expose an equivalent of `getrusage`, so measurement uses
  `libc::getrusage` in `app/` — the binding to the system call, not a metrics library. The core has
  no dependencies beyond `std` and `chrono`. `ratatui`/`crossterm` enter only in the TUI change.
- **Specs**: one delta in `session-source`, with no effect on `observer-tui` or `theme-config`.
- **Fixtures**: the 10 existing fixtures suffice for the scenarios in this change; the resumed-agent
  case (meta with completion, then meta without it) is an in-test fixture mutation, not a new
  fixture.
- **No migration**: project has no users and no persisted data. The Python panel continues to exist
  and serves as the reference for CPU comparison.
