# Findings: the bugs the Python implementation committed

Each item below was a **real** defect, found in code review or by actually using the
dashboard. All of them went unnoticed by a green test suite — which is why each one comes
with the test that catches it.

A port does not inherit the code, but it inherits the pitfalls. This is the list of them.

---

## Data model and reading

### 1. Missing `finished` treated as an indeterminate state
**Symptom**: `active 0 · unknown 2` with two agents demonstrably running.
**Cause**: the key is only written when the agent finishes. See `PLATFORM.md`, pitfall no. 1.
**Test**: meta without `finished` with a transcript written just now ⇒ running; with a
transcript idle for longer than the interval ⇒ unknown.

### 2. Resumed agent stuck in "done"
**Symptom**: an agent at work does not appear in the tree.
**Cause**: the observer stopped re-reading `meta.json` after the first completion, and the
state forbade reopening a terminal node. On resume, Claude Code rewrites the meta **without**
the completion mark.
**Test**: apply meta with `finished: true`, then meta without the key ⇒ node goes back to
running, with `finished_at` cleared.

### 3. One agent becoming two nodes, one of them a permanent ghost
**Symptom**: active count doubled; a "running" node that never leaves.
**Cause**: a `meta.json` without `toolUseId` created a node keyed by the agent's own id;
the `Agent` call event did not match it and created a second one. The extra node had no
agent identifier, so the liveness signal never found it and it had no path out of
"running".
**Test**: apply the meta **before** the creation event ⇒ a single node; and every node must
have a path to become done or unknown.

### 4. Timestamp without timezone crashing the application
**Symptom**: `TypeError` when comparing dates, with the TUI crashing.
**Cause**: a date read from the transcript without a timezone compared against a
timezone-aware "now".
**Test**: a line with a timezone-less timestamp breaks no comparison.

### 5. Silence mistaken for idleness
**Symptom**: session marked idle while the model was thinking.
**Cause**: rule "N seconds without an event ⇒ idle", with a short N. See `PLATFORM.md`,
pitfall no. 3.
**Test**: open turn, 90 s of silence ⇒ still busy; end of turn ⇒ idle.

### 6. User prompt *closing* the turn
**Symptom**: the session showed up idle right after you sent a message.
**Cause**: the prompt was treated as "not an assistant turn".
**Test**: user prompt ⇒ session busy.

---

## Log

### 7. Two sources, wrong order
**Symptom**: the sub-agents' history all appeared after the main session's.
**Cause**: entries appended in **reading** order, not timestamp order.
**Test**: interleaved events from two transcripts ⇒ log in chronological order, with the
entry cap respected.

### 8. Late entry that never shows on screen
**Symptom**: the entry exists in the state and is not drawn.
**Cause**: the signature that decides whether the panel changed was `(count, last entry)`,
which **does not change** when the log is full and the insertion happens in the middle.
**Test**: full log, out-of-order insertion ⇒ panel redraws.

### 9. Content leak
It never happened, but it is the rule that prevented it: prompts and tool results enter the
log as a **one-line summary**, with the omitted size indicated. The screen may end up in a
recording or a screen share.

---

## Interface

### 10. Degradation chosen by an estimate that disagrees with the drawing
**Symptom**: nodes still at full size **and** `+4 active not shown` at the same time.
**Cause**: the degradation step was chosen by a height calculation; the placement afterwards
hid agents anyway, and nobody reconciled the two.
**Fix**: actually place each candidate step and **count the hidden ones**. The step that
hides the fewest wins; on a tie, the least degraded.

### 11. Hiding a component with free space on screen
**Symptom**: `+3 active not shown` with 4 blank lines at the bottom.
**Cause**: the cut dropped the whole branch of the next sibling instead of fitting the nodes
that still fit.
**Test** (property, holds for any layout): if any component is hidden, then there is **no
room for one more** — never free lines with something hidden.

### 12. Width measured in characters, not cells
**Symptom**: emoji and CJK overflow the box border.
**Cause**: `len()` instead of the terminal cell width.
**Performance caveat**: measuring cell by cell is expensive (see `PERFORMANCE.md`). The way
is a shortcut for ASCII text, which is almost everything.

### 13. Card content cut off when the title wraps
**Symptom**: state and meter vanished from cards whose title took two lines.
**Cause**: block height computed without counting the title wrap.
**Test**: description of 60+ characters and a long model name ⇒ all the card's information
is still present.

### 14. Timer firing after the screen is torn down
**Symptom**: intermittent failure in ~12% of runs; in real life, an exception on exit.
**Cause**: the tick kept querying widgets that had already been removed.
**Fix**: stop the timer on teardown and return early from the tick when the application is
shutting down. Afterwards: **0 failures in 40 runs**.

### 15. Color with vocabulary mixed up between libraries
**Symptom**: the application **crashed on startup** with a value the validation had
accepted.
**Cause**: in the Python stack there were two color vocabularies — the rendering one
(`magenta`, `bright_black`, `default`) and the CSS one (`ansi_magenta`…) — and the
validation used one while the drawing used the other.
**Lesson for the port**: if the chosen TUI has more than one way of naming color,
**validate in the same vocabulary you will draw in**, and test with an uppercase name
(`"Red"`), with spaces (`" blue "`), and with short hexadecimal (`#fff`).

### 16. Color alone carrying information
A rule the spec imposes: everything color conveys must exist **also as text**. The only
allowed exception is the last degradation step, where each agent becomes a mark — and
there the identification remains available in the log and the counts in the footer.

---

## Process

### 17. Non-interference check on a live directory
Comparing the `~/.claude` tree before and after **an active session** always reports a
difference, because Claude Code itself is writing. The check has to run on a **static
copy**.

### 18. Headless capture does not prove appearance on a light terminal
Image export from a TUI resolves ANSI colors with the library's own palette, not the
emulator's. Theme inheritance can **only be verified by running in a real terminal** — it
was the only task in the project left open for that reason.

### 19. Without a commit, nothing is demonstrable
Several regression tests could not be proven to "fail before" because the project had no
commit to compare against. Start the port with a baseline commit.
