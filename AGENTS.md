# agent-manager — Agent Guidelines

For any code change in this repository (features, bug fixes, refactors), load
and follow the project workflow skill:

- [agent-manager-dev](.agents/skills/agent-manager-dev/SKILL.md)

## Non-Negotiable Summary

1. **Preserve invariants**: `crates/monitor-domain/` is pure (no I/O or clock);
   CLI/TUI/monitoring live in `crates/cli/` and `crates/monitor/`, and memory
   integration lives in `crates/memory/`. The app is strictly read-only over
   `~/.claude`, `~/.gemini/antigravity-cli`, and `~/.local/share/opencode`
   (`crates/memory/` writes exclusively to the user's memory vault / `agy-bundle`
   under `$XDG_DATA_HOME/agent-manager` or `~/.local/share/agent-manager`).
2. **Validate before finishing**:
   - `cargo fmt --all --check`
   - `./scripts/lint.sh`
   - `cargo test --workspace`
3. **Keep `README.md` in sync** when CLI flags, subcommands, keybindings, or
   visible behavior change.
4. **Always install locally via cargo after development**:
   - `cargo build --release --locked`
   - `cargo install --path crates/cli --locked --force`
   - Verify `~/.cargo/bin/agent-manager` was updated.
5. **Commit and push cleanly at the end**: short lowercase English commit
   message, staging only task-related files, no AI attribution trailers, and run
   `git push` after committing.
