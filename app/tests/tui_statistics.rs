//! 15.1: `--stats` under a pseudo-terminal (`script`): the line exists in
//! `stderr` after the terminal is restored, the number is >= 0 and the exit
//! code is 0; without the option, nothing is printed. Only reads a fixture copy; `HOME` and
//! `XDG_CONFIG_HOME` point to a temporary directory.

#![cfg(unix)]

mod common;

use common::*;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

struct Outcome {
    code: Option<i32>,
    stderr: String,
}

/// Opens the panel in the pseudo-terminal, waits a moment, presses `q` and returns the
/// that the process wrote to `stderr` (redirected to a file, outside the
/// terminal) and the exit code.
fn run_loop(options: &str) -> Outcome {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let dir = tmp.path();
    let errors = dir.join("stderr.txt");
    let script = r#"
        stty rows 30 cols 100
        "$BIN" $OPTIONS --file "$TRANSCRIPT" 2> "$ERRORS"
        exit $?
    "#;
    let mut cmd = Command::new("script");
    #[cfg(target_os = "macos")]
    cmd.args(["-q", "/dev/null", "sh", "-c", script]);
    #[cfg(not(target_os = "macos"))]
    cmd.args(["-q", "-e", "-c", script, "/dev/null"]);
    let mut child = cmd
        .env("TERM", "xterm-256color")
        .env("BIN", env!("CARGO_BIN_EXE_agent-monitor"))
        .env("OPTIONS", options)
        .env("TRANSCRIPT", &transcript)
        .env("ERRORS", &errors)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run script");
    let mut output = child.stdout.take().expect("stdout");
    let drain = thread::spawn(move || {
        let mut discard = Vec::new();
        let _ = output.read_to_end(&mut discard);
    });
    thread::sleep(Duration::from_millis(1500));
    let mut entry = child.stdin.take().expect("stdin");
    entry.write_all(b"q").expect("send q");
    entry.flush().expect("flush");
    std::mem::forget(entry);
    let state = child.wait().expect("wait for script");
    drain.join().expect("drain");
    Outcome {
        code: state.code(),
        stderr: std::fs::read_to_string(&errors).unwrap_or_default(),
    }
}

#[test]
fn statistics_prints_one_line_with_non_negative_cpu_and_exits_with_zero() {
    let r = run_loop("--stats");
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    let lines: Vec<&str> = r.stderr.lines().collect();
    assert_eq!(lines.len(), 1, "expected one line: {:?}", r.stderr);
    let line = lines[0];
    assert!(line.starts_with("statistics: cpu "), "{line}");
    let number = line["statistics: cpu ".len()..]
        .split('%')
        .next()
        .expect("number")
        .parse::<f64>()
        .expect("the CPU is a number");
    assert!(number >= 0.0, "{line}");
    for snippet in ["window ", "initial load", "busy", "idle", "draws "] {
        assert!(line.contains(snippet), "missing {snippet:?}: {line}");
    }
    println!("15.1: {line}");
}

#[test]
fn without_the_option_nothing_is_printed_to_stderr() {
    let r = run_loop("");
    assert_eq!(r.code, Some(0));
    assert_eq!(r.stderr, "", "stderr should be empty");
}
