## Context

Motivation and scope: see `proposal.md`. Contract: `openspec/specs/session-source/spec.md` (plus the liveness signal delta). On-disk format and pitfalls: `docs/PLATFORM.md`. Inherited defects: `docs/FINDINGS.md`. CPU numbers: `docs/PERFORMANCE.md`.

Facts shaping the design:

- The transcript format is **internal and uncontracted**; it changes across Claude Code versions. When it changes, the panel must show *less*, never break.
- Two file types behave in opposite ways: `.jsonl` is **append-only**; sub-agent `meta.json` is **rewritten** (the `finished` key appears only upon completion and disappears when the agent is resumed).
- The `<id>` in the filename `agent-<id>.jsonl` exists in 667/667 measured agents; `toolUseId` in meta exists in 666/667.
- Fixtures under `tests/fixtures/<case>/projects/-Users-dev-proj-demo/...` mirror the `~/.claude/` tree.
- There is no git repository and no code yet. This change covers `session-source` only, with no terminal.

Reference measurement (Python, 36 sub-agents, 1,000-entry log, `process_time()` over `perf_counter()`, percentage of one core): whole application ~11%; polling at 200 ms **0.87%** (1.77 ms per round); polling at 500 ms 0.34%; initial load 0.13 s of CPU, once; rendering ~10%. Target: under 3%. Caveat from `PERFORMANCE.md` itself: the ~11% figure was measured before an ongoing Python optimization and needs to be re-verified before being used as justification (see Open Questions).

## Goals / Non-Goals

**Goals:**

- Make dependency direction a verifiable fact of `Cargo.toml`, not a folder convention.
- Make unrepresentable, through types, the findings that Python solved with tests.
- Prove the architecture by a verifiable criterion: **all 71 spec scenarios run without a terminal and without `~/.claude`**.
- Establish CPU measurement on the Rust side using the same method as Python, so the "after" number is directly comparable.

**Non-Goals:**

- TUI, rendered agent tree, theming, frame rate, and on-screen CPU indicator. None of that belongs here; decisions D9 and D11 only record what is already settled for the next change.
- Filesystem event watching (`notify`); see D7.
- More than two crates, or traits to abstract the filesystem or clock; see D2.
- Any writes under `~/.claude`.

## Decisions

### D1 — Two crates, and dependency direction as a fact of `Cargo.toml`

Workspace with `domain/` and `app/`. `domain/` depends only on `std` and `chrono`. `app/` depends on `domain` plus adapters (`serde`/`serde_json`, `toml`, `libc`). The core **cannot** name `ratatui`, `serde_json`, or `toml`, because those dependencies are not in its `Cargo.toml`: violating the rule is a compile error, not a review comment.

**What `Cargo.toml` does not block**, and must be stated plainly: `std::fs` and `SystemTime::now()` live in `std` and are reachable from any crate. For those, the guard is a `clippy.toml` inside `domain/` with `disallowed-types` (`std::fs::File`) and `disallowed-methods` (`std::fs::read_to_string`, `std::fs::metadata`, `std::time::SystemTime::now`, `std::time::Instant::now`) — mechanical and CI-verifiable, unlike `grep`. **Verified in phase A**: per-crate `clippy.toml` IS respected inside the workspace — with `std::fs::metadata` and `SystemTime::now` planted in `domain`, `cargo clippy -p domain -- -D warnings` rejected both with `use of a disallowed method`. The guard is genuinely mechanical, and the `grep` in task 12.2 serves as a redundant safety net rather than the primary guard.

*Alternative*: seven crates (one per layer). Rejected: the opposite smell, ceremony without a second reason to exist. Two is the limit.

*Criterion for success*: the **29 scenarios of `session-source`** run without a terminal and without `~/.claude` (all 71 project-wide can only be verified once the TUI and theme exist). If any scenario requires either, the boundary is in the wrong place.

### D2 — Zero `dyn`: there is no second real implementation

The filesystem adapter receives a **root path**; a fixture is a real `~/.claude` tree, so no trait is needed for testing. `now` and the staleness interval enter functions as **injected values**, not as a `trait Clock`. Introduce a trait only when a real second implementation appears; today there is none.

*Alternative*: `trait Clock` and `trait Fs` with test doubles. Rejected: the test double would be the only second implementation, and on-disk fixtures already exercise the real path, including what a double would hide (mtime, truncation, half-written lines).

### D3 — Node identity comes from disk

The node key is the `<id>` from the filename `agent-<id>.jsonl`: total and unique (667/667). `toolUseId` (666/667) **cannot** be the key. The transcript `Agent` event only **enriches** an existing node with parentage; it never creates a node. Thus, the phantom node without an agent id and without an exit path (finding 3) cannot be constructed: no code creates a node outside on-disk discovery.

*Alternative*: key by `toolUseId` and create nodes on the `Agent` event (what Python did). Rejected: that is the root cause of finding 3, and fails on the 1 in 667 agent missing the field.

### D4 — Derived agent state, not accumulated (central decision)

A node stores **raw observations only**: id, meta snapshot (`Option` fields), meta mtime, transcript mtime. State is a pure, stateless function:

```
state = f(observation, now, interval)
  stoppedByUser          ⇒ stopped
  finished: true         ⇒ completed
  else, liveness = max(transcript_mtime, meta_mtime)
    now − liveness < interval ⇒ running
    else                      ⇒ unknown
```

Recomputed every round. Consequences:

- **Finding 1** (missing `finished` read as indeterminate) gets a single owner: the rule lives in this function and nowhere else.
- **Finding 2** (resumed agent stuck in completed) becomes **unrepresentable**. The function has no memory: a rewritten meta without completion yields "running" again. There is no transition someone can accidentally forbid, and `finished_at` is **derived** from meta rather than a field to clear.
- **Finding 3** becomes unrepresentable via the key (D3).
- Taking `max` with the meta mtime is the `session-source` delta from the proposal: it resolves the contradiction between "cold agent turns unknown" and "resumed agent returns to running". A resumed agent just rewrote meta, has not yet written to its transcript, and without `max` would fall into unknown.

*Alternative*: accumulated state machine with transitions (Python). Rejected: every forbidden transition is a bug waiting to be written, and findings 1 and 2 were born right there.

*Performance*: recomputing is one comparison per agent per round; the budget comes from measurement (D8), not guesswork.

### D5 — The boundary between deriving and accumulating

Rule: **derive from what is rewritten; accumulate only over what is append-only.** `meta.json` is rewritten, and accumulating over it caused findings 1, 2, and 3. `.jsonl` is append-only and each line is seen once, so folding there is safe.

**But append-only is not enough: folding also requires events to be distinct.** Measured across 28,695 real lines from 25 sessions on this machine: out of 5,011 `assistant` lines, **1,745 `message.id` values appear in more than one line repeating the same `usage`** — 942 in two lines, 654 in three, 136 in four, and up to six. In 100% of cases the repeated `usage` is identical, meaning it is **repetition of the same consumption, not new consumption**. Summing per line inflates total tokens by roughly 2.5×, and an inflated on-screen total is precisely the kind of figure the project forbids. Therefore token folding is by **distinct `message.id`**, not per line.

| Derived (recomputed) | Accumulated (folded over events) |
| --- | --- |
| state of each agent | token totals |
| parentage / tree | log entries |
| counts by state | unrecognized-line counter |
| | open/closed turn; agent activity volume |

Hybrid case, and this is what the spec calls for: `session_busy = open_turn (folded from events) && (now − transcript_mtime < interval) (derived)`. The user prompt opens the turn (finding 6); silence within the interval closes nothing (finding 5); only turn end closes it, and the interval is the safeguard for a dead session.

Incremental reading (retaining an incomplete trailing line; resetting the offset when the file shrinks or is replaced, rebuilding the fold from scratch) belongs to the adapter in `app/`; `domain` only sees complete lines.

### D6 — Three distinct intervals that must not be conflated

| Interval | What it controls | Value | Nature |
| --- | --- | --- | --- |
| Polling | how often disk is checked | 200 ms | reading cost; spec requires ≤ 1 s delay, 5× headroom |
| Frame rate | how often the screen is drawn | **outside this change** | CPU dial (~10 of the ~11% in Python) |
| Staleness | when "no signal" becomes unknown / idle session | 5 min, configurable | **semantics**: changes what the panel asserts |

Frame rate: **decided and deferred**. Becomes a delta on `observer-tui` in the TUI change. Note for then: drawing does not need to track polling; `draw` when `changed || animation_tick`, and since the spec requires motion only while the session is busy, an idle panel draws almost nothing. Already settled for then: **fixed and configurable** rate.

### D7 — Polling at 200 ms, without `notify`

Original measurement: reading at **0.87%** of one core with 36 agents at 200 ms, in Python. Rust target: reading well below that (see D8). `notify` coalesces events on macOS, has its own latency, and would still require polling fallback to detect file truncation and replacement. It does not pay for itself.

*Alternative*: poll at 500 ms (0.34% in Python). Rejected: saves ~0.5 percentage points and hurts latency needlessly; 200 ms leaves 5× headroom below the spec's 1 s bound.

### D8 — CPU measurement: before and after every performance decision

Project rule: every performance decision cites the Python number and the target, and states how it will be measured on the Rust side.

| Decision | Before (Python, measured) | Target | How to measure in Rust |
| --- | --- | --- | --- |
| 200 ms polling without `notify` (D7) | 0.87% of one core, 1.77 ms/round, 36 agents | reading ≪ 3% of total; expected well below 0.87% | headless mode polling a 36-agent fixture over a 10 s window; process CPU ÷ wall time, as % of one core |
| Derived state recomputed per round (D4) | no equivalent (Python accumulated) | per-round cost within the same budget | same run, comparing a round with and without recomputation; record ms/round |
| Initial history load (D5) | 0.13 s of CPU, once | no higher than this | CPU time of the first round over the large fixture |
| Whole application | ~11% (re-verify) | < 3% | only in the TUI change |

Method: the same as Python (process CPU over wall time, 10 s window, 36 sub-agents, 200 ms polling), so numbers remain comparable. `std` does not expose an equivalent of `getrusage`, so process CPU comes from `libc::getrusage` (`ru_utime` + `ru_stime`) **in `app/`** — `libc` is the binding to the system call named by `PERFORMANCE.md` itself, not a CPU metrics crate, and `domain/` stays dependency-free. Measuring externally (`/usr/bin/time -l`) would work for this change, but not for the title-bar CPU indicator that the TUI change will need: deciding now avoids deciding twice. Python's "before" figure is **re-verified** before serving as justification. This change delivers reading; the total waits for the TUI.

### D9 — Anti-corruption layer and eight-event vocabulary

Transcript line → domain event: session start, user prompt, assistant turn, tool use start, tool result, sub-agent start, sub-agent end, turn end. No downstream consumer sees raw lines, because the format is internal and changes between versions. Translation lives solely in `app/` (where `serde_json` lives); `domain` receives already typed events. Unrecognized types go to a **counter**, not an error (a real long session exceeds 2,000 of them, and that is the normal case). Prompts and tool results become one-line summaries indicating the omitted length (finding 9); `isMeta: true` lines are not prompts.

*Alternative*: expose `serde_json::Value` to the core. Rejected: the internal format would leak across the entire system.

### D10 — Clean code the way Rust offers it: illegal states unrepresentable

| Invariant | How the type enforces it |
| --- | --- |
| missing field never gets a default disguised as real data | `Option<T>` on every optional field; `#[serde(default)]` on a semantic field is precisely the bug the invariant forbids |
| no progress numbers | the node type **has no** progress field; no UI can invent one |
| agent state | 4-variant `enum`, not `Option<bool>` passed around |
| finding 3 conflated two id kinds | newtypes `AgentId`, `ToolUseId`, `SessionId`; swapping them is a compile error |
| finding 4 (naive timestamp without timezone) | `DateTime<Utc>` in the core: a naive timestamp cannot be compared without explicit conversion, turning it into a compile error instead of a runtime exception |
| unknown line / malformed JSON / truncated line | **not errors**: expected inputs, tracked by counters. Modeling them as `Err` pollutes the whole pipeline |
| real failure | `Result` only at the boundary: session does not exist, no read permission ⇒ exit with code ≠ 0 |

`clippy` with `unwrap_used` **denied in the `domain` crate**.

### D11 — Which findings die for free, and which do not

| Finding | Fate |
| --- | --- |
| 1, 2, 3 | die by representation (D3, D4) |
| 4 | dies by type (D10) |
| 8 | dies: monotonic revision counter replacing the `(count, last_entry)` signature |
| 14 | dies: own event loop, no detached timer surviving the widget (applies in TUI) |
| 5, 6 | are **rules**, not representation; require tests (D5) |
| 7 | dies if the log is a container ordered by `(timestamp, seq)` instead of `Vec` with `push` |
| 9 | summary rule in D9; test |
| 17 | process: non-interference check against a **static copy** |
| 19 | process: baseline commit before any regression test |
| 10, 11, 12 | belong to the TUI; deferred to the next change |

Recorded for the next change: TOML configuration keys in **English** (closes the original open question, which had chosen Portuguese); tree degradation by **actually placing each candidate stage and counting hidden nodes**, choosing the one hiding fewest and, on ties, the least degraded (findings 10 and 11). Finding 11 is a **property** (`hidden > 0 ⟹ no additional node fits`), a natural candidate for `proptest`.

## Risks / Trade-offs

- **Uncontracted internal format** → anti-corruption layer (D9) plus captured fixtures; when the format changes, the panel shows less rather than breaking.
- **mtime as a liveness signal suffers from clock skew and NFS** → `SystemTime::duration_since` **returns `Err`** when mtime is in the future; the safe interpretation of that error is "just written", hence alive. Never `.unwrap()` (enforced by denied `unwrap_used` in `domain`). Test with future mtime.
- **Recomputing derived state every round costs CPU** → the budget comes from measurement (0.87% for reading alone in Python), not assumption; measure per D8 and, if it blows the budget, re-evaluate before optimizing.
- **Non-interference check against a live directory reports false positives** (Claude Code writes to it) → always run against a **static copy** (finding 17).
- **No second implementation, no trait (D2)** → if the TUI or a test requires isolating the filesystem, add the trait then, once the second implementation exists.
- **`max` in the liveness signal tolerates a spurious meta rewrite** (the agent looks alive for up to one interval) → accepted: errs on the side of showing "running" briefly, never hiding a live agent; this is the proposal's delta.

## Migration Plan

No migration: project has no users and no persisted data; the Python panel continues to exist as a CPU reference. Execution order:

1. Baseline commit (finding 19) before any regression test.
2. Workspace with `domain/` and `app/`; dependencies per D1.
3. Core: types, state function (D4), fold (D5), counts, and tree.
4. Adapters: discovery, incremental reading, anti-corruption layer.
5. Spec scenarios against fixtures; in-test fixture mutation for the resumed agent.
6. Headless mode and CPU measurement (D8).

Rollback: delete the workspace; nothing outside it is touched.

## Open Questions

- **Default frame rate value**: left for the TUI change, with measurement (D6).
- **On-screen CPU indicator**: currently absent from all specs. Does it enter as a delta on `observer-tui` or as a new requirement? Decided in the TUI change.
- **Re-verify Python's ~11%** before using it as justification (note in `PERFORMANCE.md`); if Python is already close to 3%, the port is an architectural choice rather than a performance one. Does not change this change's design.
- ~~How to obtain process CPU in Rust~~ — **resolved**: `libc::getrusage` in `app/`, see D8. `domain/` stays dependency-free, and the proposal has been updated.
