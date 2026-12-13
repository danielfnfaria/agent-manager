//! 11.1: headless mode prints the per-round summary and ends with code 0.

mod common;

use common::*;
use std::process::Command;

#[test]
fn headless_prints_summary_and_exits_with_zero() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-manager"))
        .args(["--headless", "--duration", "0.5", "--interval", "100"])
        .arg(&transcript)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "round 0:",
        "completed=1",
        "session idle",
        "tokens input=10",
        // `ai-title` in `session_basic` is now recognized (38 -> 37).
        "unrecognized=37",
        "measurement:",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

#[test]
fn headless_without_recompute_does_not_print_derived_state() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-manager"))
        .args(["--headless", "--duration", "0.3", "--no-recompute"])
        .arg(&transcript)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("no recalculation") && !text.contains("agents running"),
        "{text}"
    );
}
