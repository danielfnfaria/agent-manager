#!/bin/sh
# Lint local (CI local): the pure monitor domain, full workspace targets, and
# strict production complexity/panic-safety gates; warnings become errors.
set -e
cd "$(dirname "$0")/.."
cargo clippy -p monitor-domain --all-targets -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- \
  -D warnings \
  -D clippy::cognitive_complexity \
  -D clippy::too_many_lines \
  -D clippy::unwrap_used \
  -D clippy::expect_used \
  -D clippy::panic \
  -D clippy::todo \
  -D clippy::dbg_macro \
  -D clippy::redundant_clone \
  -D clippy::match_same_arms
