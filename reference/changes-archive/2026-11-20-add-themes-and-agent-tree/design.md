## Context

Motivation: see `proposal.md`. Requirements: `specs/theme-config/spec.md`, `specs/observer-tui/spec.md`, and `specs/session-source/spec.md`. What already exists is described in `openspec/specs/` and implemented in `src/opencow/`.

Facts established before designing, all verified on this machine:

- **Textual 8.2.8** ships with the `ansi-dark` and `ansi-light` themes, `App.ansi_color`, and `Color.parse("ansi_red")` returning a color with an ANSI slot (`Color(128, 0, 0, ansi=1)`). In other words, inheriting the terminal palette is a native capability and requires no workarounds.
- `textual.theme.Theme` is a dataclass with `name, primary, secondary, warning, error, success, accent, foreground, background, surface, panel, boost, dark, variables, ansi` — it maps directly to TOML, and `App.register_theme()` accepts one at runtime.
- `tomllib` has been in the standard library since 3.11; the project requires 3.12.
- **667 sub-agent `meta.json` files** recorded on this machine: `spawnDepth` 1 in 414, 2 in 245, and 3 in 8. `parentAgentId` appears in **253** — exactly those at depth ≥ 2. `toolUseId` appears in 666 out of 667. `stoppedByUser` in 16. `finished` is **missing in 24**.
- All sub-agent transcripts sit **side by side** in `<session>/subagents/`, with no nested directories, regardless of depth. The hierarchy lives in the fields, not the filesystem.

## Goals / Non-Goals

**Goals:**

- Theme as data resolved in one single place, never constants scattered across widgets.
- Agent hierarchy derived from an explicit field (`parentAgentId`) with a verifiable fallback (`toolUseId` ↔ `Agent` call), never from timestamp or directory-order heuristics.
- Arbitrary depth, with no hardcoded limit.
- Misconfiguration never takes the dashboard down.

**Non-Goals:**

- Switching themes via a keybinding at runtime, or reloading configuration without restarting. Configuration is read once at startup.
- Exposing Textual's entire palette to the user. The TOML covers the roles the dashboard uses and base colors; everything else comes from the terminal theme.
- History or timeline of already-finished agents. They leave the tree and remain in the log, as today.

## Decisions

### D1 — Default is the terminal: ANSI colors, not hex

The default theme becomes Textual's `ansi-dark`/`ansi-light` with `App.ansi_color = True`, and roles become ANSI names: opus → `ansi_magenta`, sonnet → `ansi_yellow`, haiku → `ansi_blue`, unknown → `ansi_bright_black`.

*Why*: that is the requirement — "the theme should match this terminal" — and it is the only way to handle light backgrounds, dark backgrounds, and custom palettes without guessing. Using ANSI slots means the user's terminal emulator decides the final color.

*Alternative*: querying the terminal background via OSC 11 and picking a hex palette. Requires raw TTY access, not every emulator responds, and it would still impose our colors over the user's.

*Accepted trade-off*: the mockup's orange does not exist in the 16-color palette; sonnet becomes yellow. Anyone who wants orange can declare a theme.

### D2 — `theme.py` stops being a lookup table and becomes a resolver

```python
@dataclass(frozen=True)
class ResolvedTheme:
    name: str
    roles: dict[str, str]          # "opus" | "sonnet" | "haiku" | "unknown" | "error" | ...
    base: dict[str, str]           # background/foreground/surface, when declared
    def color_of(self, model: str | None) -> str
    def family_label(self, model: str | None) -> str

@dataclass(frozen=True)
class ThemeLoad:
    theme: ResolvedTheme
    warnings: list[str]            # empty on the happy path
```

The `family_of` function stays as-is — the family is derived from the model id and has nothing to do with color. What disappears are the hex constants.

*Why*: widgets now ask an object for colors, and theme tests become pure-function tests without spinning up the UI.

### D3 — Configuration: one TOML file, read once, never raises

File at `${XDG_CONFIG_HOME:-~/.config}/opencow/config.toml`:

```toml
theme = "my-theme"          # optional; without this, the terminal theme is used

[themes.my-theme]
opus = "magenta"            # ANSI name, color name, or #hex
sonnet = "#e8a87c"
haiku = "ansi_blue"
error = "red"
running = "blue"
completed = "green"
background = "#0e1117"      # optional
foreground = "#c9d1d9"      # optional
```

`load_config(env, home) -> ThemeLoad` never raises: invalid TOML, missing active theme, unrecognizable color, or unreadable file become entries in `warnings`, and anything not understood falls back to the terminal. Each color is validated individually with `Color.parse`, so a bad value only invalidates that role.

*Why*: the spec requires that configuration never interrupt observation. Collecting errors as warnings instead of exceptions makes this structural rather than relying on a well-placed `try` downstream.

*Alternative*: schema validation that rejects the whole file on the first error. Simpler to write, and worse: a single typo in one role would wipe out the entire theme.

### D4 — Parentage comes from the field, with a verifiable fallback

Order for resolving an agent's parent:

1. `parentAgentId` from `meta.json`, when present (253 of the 667 cases here — all depth ≥ 2 agents).
2. Otherwise, the owner of the transcript containing the `Agent` call whose `tool_use_id` equals the agent's `toolUseId`. Since the `watcher` already feeds each sub-agent's transcript to the parser, we just record which stream each `SubagentStarted` came from.
3. Otherwise, the main session, with parentage marked as assumed — never as known.

*Why*: the explicit field is the right source; correlation by `toolUseId` is verifiable in the data (666 of 667 have the field) and uses the exact same rule that already links `meta.json` to an existing node. Directory order and creation timestamps are excluded: two agents spawned in the same second by different parents would silently corrupt the tree.

### D5 — Four-state agent status, and what missing `finished` means

`AgentStatus`: `RUNNING`, `COMPLETED` (`finished: true`), `STOPPED` (`stoppedByUser`), `UNKNOWN`. Only `RUNNING` counts as active.

**Correction made during implementation.** The first version of this design claimed that a missing `finished` field meant an indeterminate state. That is wrong, and observing a real session proved it: `meta.json` only gains the `finished` key **once the agent ends**. Measured live, with two agents demonstrably running:

| agent | `finished` | depth | last transcript write |
| --- | --- | --- | --- |
| finished executor | `true` | 1 | 769 s ago |
| running reviewer | absent | 2 | 3 s ago |
| running reviewer | absent | 2 | 5 s ago |

Under the old rule, the dashboard displayed `active 0 · unknown 2` while both were running — the exact opposite of this change's purpose. The 24 `meta.json` files without `finished` that I had counted were not indeterminate agents: they were agents **running at the moment of measurement**.

Correct rule: absence of `finished` means **running**; the status only turns `UNKNOWN` when, in addition, the agent's transcript has had no writes for longer than the **staleness interval** (default 5 minutes, configurable). Transcript writes are the available heartbeat, and 5 minutes covers an agent thinking or waiting on a long tool call without leaving a dead agent haunting the tree forever.

### D6 — The tree is a text canvas, not a widget tree

An `AgentTree` widget replaces `SubagentLane`/`SubagentCard` and draws everything as text: computes the tree (root = main session), assigns one column per depth, stacks nodes in each column, and connects parents to children with box-drawing characters.

```
main session ──┬── executor (haiku) ──┬── search  (haiku)
               │                      └── grep    (haiku)
               └── reviewer (opus)
```

*Why*: arbitrary depth with connectors that depend on neighbor positions is a layout problem, not a composition problem. Nested widgets would require measuring and repositioning on every update; with a canvas, rendering is a pure function of `(tree, width, height)` — testable without a terminal, matching how the rest of the project is already tested.

*Trade-off*: per-card CSS is lost; color and styling are applied via text markup instead.

**Overflow**: when less than the entire tree fits, the columns closest to the root are shown along with a `+N active not shown` indicator — nodes near the root explain the session better than isolated leaves.

### D7 — Pass-through node for finished ancestors

An ancestor that has already finished but has a live descendant is drawn dimmed, with its real status label. In `SessionState`, the tree is built from active agents, walking up through parents to the root and marking each finished ancestor as pass-through.

*Why*: without this, a depth-3 agent whose parent finished would either float disconnected or vanish along with its parent. The spec requires that no branch be left dangling.

### D8 — New fixtures with the same anonymization

We need a depth-3 fixture plus cases for `stoppedByUser` and missing `finished`. The raw material exists on this machine, but from sessions in **another work workspace**: anonymization must strip company names, paths, and task descriptions, and the cleanliness test must scan for those terms too, not just the username.

## Risks / Trade-offs

- **Poor ANSI palettes**: in a terminal where blue and magenta look nearly identical, color stops distinguishing models → text always carries the same information (existing requirement), and anyone wanting precision can declare a theme.
- **Textual's `ansi_color` may not cover all existing CSS** (borders, panels) → migrating `app.tcss` ships together, and acceptance criteria include viewing the dashboard in both light and dark terminals.
- **Unknown-status agents accumulating** → they do not enter the tree; they only appear in the footer count with their status label.
- **Deep nesting in a narrow terminal**: with four or more levels, each column becomes too short → overflow trims the columns farthest from the root, and the existing small-terminal breakpoint still applies.
- **Uncontracted internal fields** (`parentAgentId`, `stoppedByUser`): could disappear in a new Claude Code release → each has a fallback defined in D4 and D5; absence degrades to "assumed" or "unknown", never to an error.
- **README screenshot becomes outdated** as soon as the tree replaces the lane → regenerate it from the fixture, just as before.

## Migration Plan

No external users and no persisted data: no data migration required. Changing `theme.py` is internal, and failures on old constants are desirable because they highlight every call site to update. With no configuration at all, the dashboard keeps working, now using the terminal's colors.

## Open Questions

- TOML key naming (`running`, `completed` vs. localized names). Chose consistent naming with the rest of the project; changing it later is a one-line change in the reader.
- Node width in the tree (24 columns as a starting point) and how many levels fit before overflow — tunable with real usage, with no impact on the spec or tasks.
