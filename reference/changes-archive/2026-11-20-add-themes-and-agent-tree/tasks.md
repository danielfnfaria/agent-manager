## 1. Fixtures with Hierarchy and Edge States

- [x] 1.1 Capture from real sessions and anonymize a `tests/fixtures/session_deep/` fixture with agents across three levels (`spawnDepth` 1, 2, and 3), preserving `parentAgentId`, `toolUseId`, `spawnDepth`, `finished`, and `model`; verify that every `.jsonl` is valid JSON line by line and that the parentage chain closes from leaf back to the main session.
- [x] 1.2 Derive edge-state fixtures — `session_agent_stopped/` (a `meta.json` with `stoppedByUser: true`) and `session_agent_unknown/` (a `meta.json` without `finished`) — plus a depth-2 agent case **without** `parentAgentId`, to exercise the `toolUseId` fallback; verify with a test that loads each fixture and asserts its specific property.
- [x] 1.3 Extend the fixture cleanliness test to check, in addition to the username, the names of the other workspaces and companies present in the source sessions; verify by running `grep -ril` with the full list and requiring empty output.

## 2. Theme Configuration

- [x] 2.1 Implement config file resolution (`XDG_CONFIG_HOME` when set and non-empty, otherwise `~/.config`, suffix `opencow/config.toml`); verify with table-driven tests covering set, empty, and unset variable cases.
- [x] 2.2 Implement `load_config(env, home) -> ThemeLoad` using `tomllib`, returning the resolved theme and list of warnings **without ever raising**; verify against the `theme-config` spec scenarios: missing file, malformed TOML, missing active theme, invalid color, and unreadable file.
- [x] 2.3 Implement partial-theme merging over the terminal default, with per-field validation via `Color.parse` (an invalid value drops only that role); verify with a test declaring a single role and asserting the rest retain terminal defaults, and another mixing one valid role with one invalid role.
- [x] 2.4 Write a commented example `config.toml` in `docs/` and reference it in the README; verify that the example loads with zero warnings.

## 3. Resolved `theme.py` Instead of Constants

- [x] 3.1 Replace the hex constants with `ResolvedTheme` (providing `color_of`, `family_label`, and roles `opus`, `sonnet`, `haiku`, `unknown`, `error`, `running`, `completed`), keeping `family_of` unchanged; verify existing `family_of` tests keep passing untouched.
- [x] 3.2 Implement the default theme with ANSI names (`ansi_magenta`, `ansi_yellow`, `ansi_blue`, `ansi_bright_black`); verify with a test that every default color is accepted by `Color.parse` and returns a color with an ANSI slot.
- [x] 3.3 Update all consumers of the old constants (`widgets/header.py`, `widgets/footer.py`, `widgets/log.py`, `widgets/graph.py`, `widgets/notice.py`) to query colors from the resolved theme; verify clean `uv run pytest -q` and `ruff check .`.
- [x] 3.4 Wire the theme into the app: `ansi_color` enabled, `ansi-dark`/`ansi-light` as base theme, user theme registered when present, and `app.tcss` free of hardcoded colors; verify with a headless test that the app mounts with both the default theme and a custom theme.
- [x] 3.5 Display configuration warnings in the existing notice panel without blocking observation; verify with a headless test that a `ThemeLoad` with warnings shows the message and the session continues being observed.

## 4. Parentage and Agent Status in the Model

- [x] 4.1 Introduce `AgentStatus` with `RUNNING`, `COMPLETED`, `STOPPED`, and `UNKNOWN`, replacing the completion boolean on `SubagentNode`; verify with tests that `stoppedByUser` maps to `STOPPED`, missing `finished` maps to `UNKNOWN`, and only `RUNNING` counts as active.
- [x] 4.2 Add `parent_id` and `parent_assumed` to `SubagentNode` and update `parse_subagent_meta` to read `parentAgentId` and `stoppedByUser`; verify against the `session_deep` fixture that every node points to the right parent.
- [x] 4.3 Implement the `toolUseId` parentage fallback in `watcher`: record which transcript emitted each `SubagentStarted` and use it as the parent when `meta.json` lacks `parentAgentId`; verify with the depth-2 fixture without `parentAgentId`, asserting the right parent and `parent_assumed=False`.
- [x] 4.4 Implement assumed parentage for unresolved cases (child of main session, flagged); verify with a test that the flag is set and the node is not presented as known parentage.
- [x] 4.5 Implement tree assembly in `SessionState` — `agent_tree(now)` rooted at the main session, containing active agents and, as pass-through nodes, finished ancestors along the path to them; verify with tests for three levels, a finished ancestor with a live descendant, and zero active agents.
- [x] 4.6 Update state counts to aggregate by `AgentStatus` (active, completed, stopped, unknown); verify against `session_deep` asserting each count.

## 5. The Tree on Screen

- [x] 5.1 Implement the `AgentTree` widget rendering the tree horizontally — one column per depth, stacked nodes, box-drawing connectors linking each node to its parent; verify with pure-layout tests (known tree → expected text) for one, two, and three levels.
- [x] 5.2 Implement node contents (description, type, model, status, meter labeled `activity`), with colors from the theme; verify with a test asserting the presence of `activity` and the absence of `%` and `progress`.
- [x] 5.3 Implement pass-through nodes (finished ancestor, dimmed, with real status in text) and ensure no active node lacks a path to the root; verify with a test of a finished ancestor with a live descendant.
- [x] 5.4 Implement removal of completed agents from the tree and overflow (`+N active not shown`, trimming columns farthest from the root); verify with a test completing an agent and asserting it disappears, and another with fifteen active agents in a narrow area.
- [x] 5.5 Replace `SubagentLane`/`SubagentCard` with `AgentTree` in `GraphPane` and remove dead code; verify clean `uv run pytest -q` and `ruff check .`, with no remaining references to the removed widgets.
- [x] 5.6 Update the status bar to `active n · completed m` (plus stopped and unknown when non-zero) and the compact-mode summary line; verify with a headless test in both modes.

## 6. Wiring, Verification, and Documentation

- [x] 6.1 Wire theme configuration into the startup flow (CLI → loading → app), keeping the dashboard working with no config file at all; verify by running `uv run opencow` with and without `config.toml`, and with an intentionally broken `config.toml`.
- [x] 6.2 End-to-end verification with a real session: open `claude` in another pane, spawn a sub-agent that in turn spawns another, and confirm the tree shows all three levels, an agent vanishes upon completion, and the footer preserves the count.
- [ ] 6.3 Visual verification in a light terminal and a dark terminal, with no config, confirming the dashboard matches the terminal palette in both cases; record both screenshots.
- [x] 6.4 Non-interference verification: compare the `~/.claude` tree before and after a full observation run, confirming nothing was created, modified, or removed.
- [x] 6.5 Regenerate `docs/screenshot.svg` from a hierarchical fixture and update the README sections on themes, configuration, and what the dashboard shows; verify that the README describes the tree and config file, and that the screenshot contains no personal data.
