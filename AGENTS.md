# agent-monitor — Agent Guidelines

For any code change in this repository (features, bug fixes, refactors), load
and follow the project workflow skill:

- [agent-monitor-dev](.agents/skills/agent-monitor-dev/SKILL.md)

## Non-Negotiable Summary

1. **Preserve invariants**: `domain/` is pure (no I/O or clock); the app is
   strictly read-only over `~/.claude` and `~/.gemini/antigravity-cli`.
2. **Validate before finishing**:
   - `cargo fmt --all --check`
   - `./scripts/lint.sh`
   - `cargo test --workspace`
3. **Keep `README.md` in sync** when CLI flags, subcommands, keybindings, or
   visible behavior change.
4. **Always install locally via cargo after development**:
   - `cargo build --release --locked`
   - `cargo install --path app --locked --force`
   - Verify `~/.cargo/bin/agent-monitor` was updated.
5. **Commit cleanly at the end**: short lowercase English commit message,
   staging only task-related files, no AI attribution trailers, and no `git push`
   unless requested.
