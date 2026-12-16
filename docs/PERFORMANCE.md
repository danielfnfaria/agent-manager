# Performance: why a port exists

The Python/Textual implementation spends **~11% of one core** merely watching a session.
For a text monitor, that is a lot — and it is what motivated this directory.

> **Check this number before using it as justification.** When these documents were
> written, an optimization was under way in the Python project (a shortcut for ASCII text
> in the width measurement, and an end to rebuilding the canvas on every frame). If it has
> brought the dashboard close to 3%, the port becomes an architecture choice — single
> binary, no runtime — and not a performance necessity. The original project has a CPU
> indicator in its own title bar; run `uv run opencow` there and see the current value
> before deciding.

The numbers below were measured with `time.process_time()` over `time.perf_counter()`
(process CPU against wall time, as a percentage of **one** core), watching a real session
with **36 sub-agents** and a full log of 1,000 entries.

## Where the cost is

| Part | CPU of one core |
| --- | --- |
| Whole application | **~11%** |
| **Reading the transcripts**, polling at 0.2 s | **0.87%** — 1.77 ms per round |
| Reading with polling at 0.5 s | 0.34% |
| Initial history load | 0.13 s of CPU, a single time |
| **Rendering** (difference) | **~10%** |

The conclusion that matters most for the port: **reading is not the problem**. Reading and
translating the transcripts of 36 sub-agents every 200 ms costs less than 1% in pure
Python. Lowering the polling frequency would save half a percentage point and worsen
latency for nothing.

**The 10 points are in the drawing.**

## The profile, over 5 seconds of observation

| Calls | Function |
| --- | --- |
| **191,325** | cell width measurement |
| 24,999 | `str.translate` (rendering) |
| 14,179 | TUI content render |
| 6,866 | JSON decoding |
| 4,122 | cell write to the canvas |

That is ~38 thousand width measurements **per second**. Two causes combined:

1. the canvas measured width **character by character** (a legitimate fix for emoji and
   CJK, done the expensive way);
2. the whole canvas — ~6,000 cells — was rebuilt **8 times per second**, because of the
   pulse animation on the connectors.

## The three lessons for any port

1. **ASCII text does not need cell measurement.** It is the overwhelming majority of what
   is drawn; the width is 1 per character. Make the expensive path apply only when there
   is a non-ASCII character, decided once per string.

2. **Do not rebuild the canvas per frame.** Between two animation frames only a few cells
   change (the connector pulse and the running mark). Rebuilding everything to move one
   character is the bulk of the cost.

3. **Question the frame rate.** The 8 frames per second were chosen without measuring. If 4
   are equally fluid, they cost half.

## Target

Below **3% of one core** under the same conditions (36 sub-agents, polling at 0.2 s,
10 s window). In Rust or Go, with incremental redraw, the expectation is well below that
— the entire reading budget fits in a fraction of what Python spends.

**Measure before and after, with the same method.** The dashboard has its own CPU indicator
in the title bar precisely so that the number is always in view: a monitor that watches
agents has to prove it is cheap.
