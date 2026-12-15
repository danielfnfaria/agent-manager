//! 6.3: the binary exits with a non-zero code on boundary errors.

mod common;

use common::*;
use std::fs;
use std::process::Command;

fn binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-manager"));
    cmd.env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME");
    cmd
}

#[test]
fn binary_with_empty_directory_exits_with_error() {
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    fs::create_dir_all(root.join("projects")).unwrap();
    let output = binary()
        .current_dir(tmp.path())
        .args(["--root", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("no session to observe"), "{error}");
}

#[test]
fn binary_with_nonexistent_target_exits_with_error() {
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    copy_dir(&fixture("session_basic"), &root);
    let output = binary()
        .args(["--root", &root.to_string_lossy(), "--session", "ghost"])
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid target"));
}

#[test]
fn binary_with_existing_session_exits_with_zero() {
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    copy_dir(&fixture("session_basic"), &root);
    let output = binary()
        .args([
            "--root",
            &root.to_string_lossy(),
            "--project",
            "/Users/dev/proj.demo",
        ])
        // The main command opens the panel (requires a terminal); session
        // resolution is the same in headless mode, which is what fits in a test.
        .args(["--headless", "--duration", "0.1", "--quiet"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("measurement:"));
}
