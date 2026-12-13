---
name: agent-manager-dev
description: >-
  Development, validation, local cargo installation, and commit workflow for the
  agent-manager Rust repository. Use this skill whenever implementing features,
  fixing bugs, refactoring, or changing code in this workspace so every change
  respects crate invariants, passes fmt/clippy/tests, updates README.md when
  needed, installs the updated binary via cargo, and ends with a clean commit
  and push.
---

# agent-manager Development Workflow

Follow this workflow for every code change in the `agent-manager` repository. A
development task is **not complete** until the updated binary is installed via
`cargo` and verified in `~/.cargo/bin/agent-manager`.

## 1. Repository Invariants (Before & During Implementation)

Keep these non-negotiable constraints in mind while editing:

- **Crate boundary**: `crates/monitor-domain/` is strictly pure (no I/O, no
  clock, no terminal; enforced by `crates/monitor-domain/clippy.toml`). All
  filesystem, process, tmux, and TUI monitoring logic belongs in
  `crates/monitor/`, the CLI binary entrypoint and subcommand wiring belong in
  `crates/cli/`, and persistent memory vault/bundle logic belongs in
  `crates/memory/`.
- **Read-only guarantee**: Monitoring (`crates/monitor/`) and `launch` never
  create, modify, or delete anything under `~/.claude`,
  `~/.gemini/antigravity-cli`, or `~/.local/share/opencode`, and never open
  Antigravity SQLite WAL databases. `crates/memory/` writes to the user's memory
  vault under `$XDG_DATA_HOME/agent-manager` or `~/.local/share/agent-manager`
  (or an explicitly configured `vault_dir`), and only updates user-level agent
  MCP/rules configs when explicitly invoked via `agent-manager install memory` /
  `uninstall memory`.
- **Data honesty**: Missing fields remain unknown (never fake defaults), never
  invent task progress percentages, and never rely on color as the sole carrier
  of state.
- **Language**: Write code, comments, UI text, and `README.md` in English. Keep
  `openspec/` specs and proposals in Portuguese when touching them.
- **Testing discipline**: Add or update unit/integration tests covering every
  new behavior or bug fix.

## 2. Documentation Sync

Before wrapping up, check whether the change affects:

- CLI flags, subcommands, or usage lines
- Keybindings or `/` console commands
- `config.toml` options (including `[view]` and `[memory]`)
- Tmux integration (`launch`, `tmux-toggle`, `tmux-popup`, `tmux-status`)
- Memory vault/bundle behavior
- User-visible behavior or layout defaults

If yes, update `README.md` to match the implementation.

## 3. Full Validation Gate

Run all three checks from the repository root and fix any issue before moving
on:

```sh
cargo fmt --all --check
./scripts/lint.sh
cargo test --workspace
```

- If formatting fails, run `cargo fmt --all` and re-check.
- `./scripts/lint.sh` runs Clippy with `-D warnings` for `monitor-domain` and
  the full workspace (`--all-targets`). Zero warnings allowed.
- Do not skip tests or weaken assertions to make the suite pass.

## 4. Mandatory Local Installation via Cargo

After all checks pass, **always** rebuild and install the release binary locally
so the `agent-manager` command in `$PATH` reflects the new code:

```sh
cargo build --release --locked
cargo install --path crates/cli --locked --force
```

Notes:

- Keep the release build step separate from `cargo install` when running in a
  sandboxed environment (only `cargo install` writes to `~/.cargo/bin/`).
- If you intentionally added or updated dependencies in `Cargo.toml`, refresh
  `Cargo.lock` first (`cargo check`) so `--locked` succeeds cleanly.

### Verify the Installed Binary

Confirm `~/.cargo/bin/agent-manager` was updated and works:

```sh
ls -la ~/.cargo/bin/agent-manager
agent-manager --help
```

If you added or modified a CLI flag or subcommand, smoke-test that specific
flag/subcommand against the installed binary (not just `target/debug/`).

## 5. Git Commit and Push

Once validation and installation succeed, commit and push the changes cleanly:

1. Inspect `git status` and `git diff` to ensure only files belonging to the
   current task are staged (never sweep unrelated working-tree changes into the
   commit).
2. Stage the intended files and create a commit with a short, lowercase English
   message matching the repository history (e.g., `add tmux-status subcommand`,
   `fix popup border sizing`, `wire follow option into launch`).
3. Never add AI co-author trailers or attribution lines to commit messages.
4. Push the committed changes to the remote with `git push`.

## Done Checklist

- [ ] Code respects `crates/monitor-domain/` purity and read-only invariants
- [ ] Tests added/updated and `cargo test --workspace` passes
- [ ] `cargo fmt --all --check` and `./scripts/lint.sh` pass with zero warnings
- [ ] `README.md` updated if CLI, keybindings, or visible behavior changed
- [ ] `cargo install --path crates/cli --locked --force` succeeded and `~/.cargo/bin/agent-manager` verified
- [ ] Changes committed with a short lowercase English message and pushed with `git push`
