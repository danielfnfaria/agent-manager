#!/bin/sh
# Lint local (CI local): the pure monitor domain and the whole workspace, warnings become errors.
set -e
cd "$(dirname "$0")/.."
cargo clippy -p monitor-domain --all-targets -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
