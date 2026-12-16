## Why

Two gaps appeared as soon as the dashboard was used for real, alongside a session with eleven sub-agents:

1. **Colors are hardcoded.** The hex palette in `theme.py` ignores the terminal theme: in a light terminal or one with a custom palette, the dashboard clashes with everything next to it. And there is no way to adjust anything without editing code.
2. **The sub-agent lane shows everything and fails to show what matters.** It lists completed agents alongside live ones and clips whatever does not fit — in a real session, 10 cards of already-finished agents pushed the single running one off-screen. Worse: the lane is flat, so an agent spawned by another agent appears as its sibling. On this machine, out of 667 recorded sub-agents, **253 have a parent** (`parentAgentId`): 245 at depth 2 and 8 at depth 3. The hierarchy exists in the data and is thrown away on screen.

## What Changes

### Theme

- The default theme becomes **the terminal's own**: colors become ANSI slots, so the dashboard uses whichever light or dark palette the user has already configured.
- A configuration file at `~/.config/opencow/config.toml` (respecting `XDG_CONFIG_HOME`) lets users define custom themes and select the active one. Without a file, the terminal theme is used.
- A theme may be partial: anything it does not define continues to come from the terminal.
- An invalid file does not crash the dashboard — it becomes a readable warning on screen and the terminal theme remains active.
- **BREAKING** (internal, no external users yet): the hardcoded hex palette in `theme.py` is no longer the source of colors.

### Active Agent Tree

- The graph region now displays **only running agents**, arranged as a **horizontal tree**: the main session on the left, each delegation level in a column to the right, linked by connectors.

```
main session ──┬── executor (haiku) ──┬── search  (haiku)
               │                      └── grep    (haiku)
               └── reviewer (opus)
```

- Depth is real, not flattened to a single level: a sub-agent of a sub-agent appears in the third column, and so on.
- Parentage comes from `parentAgentId` in `meta.json` when present, and otherwise by correlating the agent's `toolUseId` with the `Agent` tool call in the spawning transcript — depth 1 attaches to the main session.
- A completed agent **leaves the tree**. What it leaves behind is its log record and the count in the footer.
- A completed ancestor that still leads to a live descendant is displayed dimmed as a pass-through node — the tree never displays a dangling branch.
- Status is no longer binary: beyond `running` and `completed`, we now have `stopped` (`meta.json` carries `stoppedByUser`) and `unknown` (`meta.json` lacks `finished` — occurring in 24 of the 667 cases on this machine, and pretending it means "running" would fill the tree with ghosts).

## Capabilities

### New Capabilities

- `theme-config`: discovery, reading, and validation of the theme configuration file, plus resolution of the active theme from config, terminal, and defaults.

### Modified Capabilities

- `observer-tui`: the graph region changes from a flat lane of all sub-agents to a horizontal tree of active ones only; colors come from the resolved theme rather than constants; the status bar counts active agents in addition to completed ones.
- `session-source`: derived state now exposes inter-agent parentage, real depth, and a four-value agent status instead of two.

## Impact

- **Code**: `theme.py` stops being a constants table and becomes a theme resolver; `widgets/graph.py` replaces the lane with a tree; `state.py` gains parentage and four-value status; `watcher.py` reads `parentAgentId` and `stoppedByUser`; `app.py`/`app.tcss` switch to theme colors.
- **Dependencies**: none added. `tomllib` is in the standard library since 3.11 and the project requires 3.12; Textual 8.2.8 already ships `ansi-dark`/`ansi-light` themes and accepts runtime `Theme` registration.
- **Tests**: current fixtures have only a single depth-1 sub-agent. A new depth-3 fixture plus `stoppedByUser` and missing-`finished` cases are needed, captured from real sessions and anonymized like the existing ones.
- **Format risk**: `parentAgentId` and `stoppedByUser` are uncontracted internal Claude Code fields. Their absence falls back to existing degradation rules.
