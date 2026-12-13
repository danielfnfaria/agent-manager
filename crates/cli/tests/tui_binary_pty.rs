//! Task 13.3, binary part: `agent-manager` under a pseudo-terminal (`script`),
//! for real. In each case the terminal has to come back **identical** (`stty -g`
//! before and after) and the restore sequence has to be in the output.
//! Mouse capture is an escape, invisible to `stty`: the test looks in the output for
//! the enable sequence and, **after** it, the disable one (on each path).
//! It only reads fixture copies; `HOME` and `XDG_CONFIG_HOME` point to a temporary directory.

#![cfg(unix)]

mod common;

use common::*;
use crossterm::Command as CrosstermCommand;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use monitor::tui::terminal::{ENTER_SEQUENCE, RESTORE_SEQUENCE};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What to do with the panel after it has opened.
enum Attack {
    /// Writes these bytes to the terminal (keys).
    Keys(&'static [u8]),
    /// Sends the signal to the panel process (`kill -SIGNAL`, from inside the `sh`).
    Signal(&'static str),
    /// Nothing: the panel exits by itself (forced panic).
    Nothing,
}

struct Outcome {
    code: Option<i32>,
    output: String,
    stty_before: String,
    stty_after: String,
}

fn bin_normal() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_agent-manager"))
}

/// Builds (once per test run) the binary with the feature
/// `panic-test`, in its own target directory so as not to compete with `cargo test`'s.
fn bin_with_test_panic() -> PathBuf {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("panic-test");
    let state = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["build", "--locked", "--bin", "agent-manager"])
        .args(["--features", "panic-test", "--target-dir"])
        .arg(&target)
        .stdout(Stdio::null())
        .status()
        .expect("run cargo build");
    assert!(state.success(), "build with panic-test failed");
    target.join("debug").join("agent-manager")
}

fn run_in_pty(bin: &Path, attack: Attack, forced_panic: bool) -> Outcome {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let dir = tmp.path();
    let (before, after) = (dir.join("stty-before"), dir.join("stty-after"));
    // The panel runs in the foreground, with the pseudo-terminal as input (the
    // `crossterm` on macOS does not accept a redirected `/dev/tty`). The signal comes
    // from a subshell that locates the process by the transcript's unique path.
    let script = r#"
        stty rows 30 cols 100
        stty -g > "$BEFORE"
        if [ -n "$SIGNAL" ]; then
            ( sleep 1.5; pkill -"$SIGNAL" -f "agent-manager --file $TRANSCRIPT" ) &
        fi
        "$BIN" --file "$TRANSCRIPT"
        code=$?
        stty -g > "$AFTER"
        exit $code
    "#;
    let mut cmd = Command::new("script");
    #[cfg(target_os = "macos")]
    cmd.args(["-q", "/dev/null", "sh", "-c", script]);
    #[cfg(not(target_os = "macos"))]
    cmd.args(["-q", "-e", "-c", script, "/dev/null"]);
    let mut child = cmd
        .env("TERM", "xterm-256color")
        .env("BIN", bin)
        .env("TRANSCRIPT", &transcript)
        .env("BEFORE", &before)
        .env("AFTER", &after)
        .env(
            "SIGNAL",
            if let Attack::Signal(s) = &attack {
                s
            } else {
                ""
            },
        )
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("NO_COLOR")
        .env_remove("AGENT_MONITOR_PANIC_TEST")
        .envs(forced_panic.then_some(("AGENT_MONITOR_PANIC_TEST", "1")))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run script");
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let reader = {
        let (output, mut pipe) = (output.clone(), child.stdout.take().expect("stdout"));
        thread::spawn(move || {
            let mut block = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut block) {
                if n == 0 {
                    break;
                }
                output
                    .lock()
                    .expect("output")
                    .extend_from_slice(&block[..n]);
            }
        })
    };
    let current_text = || String::from_utf8_lossy(&output.lock().expect("output")).into_owned();

    // Waits for the panel to take the terminal (up to 20 s) before attacking it.
    let limit = Instant::now() + Duration::from_secs(20);
    while !current_text().contains(ENTER_SEQUENCE) && Instant::now() < limit {
        thread::sleep(Duration::from_millis(50));
    }
    if let Attack::Keys(bytes) = attack {
        thread::sleep(Duration::from_millis(500));
        let mut entry = child.stdin.take().expect("stdin");
        entry.write_all(bytes).expect("send keys");
        entry.flush().expect("flush");
        std::mem::forget(entry); // keeps the terminal open until the panel exits
    }
    let state = child.wait().expect("wait for script");
    reader.join().expect("reader");
    let read_back = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    Outcome {
        code: state.code(),
        output: current_text(),
        stty_before: read_back(&before),
        stty_after: read_back(&after),
    }
}

/// `stty -g` without the PENDIN bit (0x2000_0000) of `lflag`. On macOS the kernel turns
/// PENDIN on by itself when the mode changes with input not yet read in the queue: it is
/// a transient driver state ("redisplay the pending input"), not a terminal
/// mode. Echo, canonical and ISIG stay in the comparison.
fn without_pendin(stty: &str) -> String {
    stty.trim()
        .split(':')
        .map(|field| match field.strip_prefix("lflag=") {
            Some(hex) => {
                let value = u64::from_str_radix(hex, 16).expect("lflag in hexadecimal");
                format!("lflag={:x}", value & !0x2000_0000)
            }
            None => field.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(":")
}

fn check_mode_equal(r: &Outcome) {
    assert!(!r.stty_before.trim().is_empty(), "stty before is empty");
    assert_eq!(
        without_pendin(&r.stty_before),
        without_pendin(&r.stty_after),
        "terminal mode changed"
    );
}

/// The ANSI sequence of a `crossterm` command, obtained from `crossterm` itself
/// (independent of the panel's constants).
fn ansi(command: impl CrosstermCommand) -> String {
    let mut text = String::new();
    command.write_ansi(&mut text).expect("write ansi");
    text
}

/// Proof that mouse capture was enabled and then disabled: the disable one
/// has to appear after the last enable one, and nothing re-enables after it.
/// Returns the position of the last disable.
fn check_mouse_capture_disabled(r: &Outcome) -> usize {
    let (enable, disable) = (ansi(EnableMouseCapture), ansi(DisableMouseCapture));
    assert!(!enable.is_empty() && !disable.is_empty());
    let enabled = r
        .output
        .rfind(&enable)
        .expect("mouse capture was not enabled in the output");
    let disabled = r.output.rfind(&disable).unwrap_or_else(|| {
        panic!(
            "mouse capture leaked: no disable sequence in the output: {:?}",
            r.output
        )
    });
    assert!(
        disabled > enabled,
        "mouse capture leaked: disable ({disabled}) does not come after enable ({enabled})"
    );
    disabled
}

fn check_terminal_restored(r: &Outcome) {
    check_mode_equal(r);
    check_mouse_capture_disabled(r);
    assert!(r.output.contains(ENTER_SEQUENCE), "did not open the panel");
    let last = r
        .output
        .rfind(RESTORE_SEQUENCE)
        .expect("restore sequence in the output");
    assert!(
        r.output[last + RESTORE_SEQUENCE.len()..]
            .chars()
            .all(char::is_whitespace),
        "output after the restore: {:?}",
        &r.output[last..]
    );
}

#[test]
fn panel_constants_match_the_crossterm_ones() {
    use monitor::tui::terminal::{MOUSE_CAPTURE_OFF_SEQUENCE, MOUSE_CAPTURE_ON_SEQUENCE};
    assert_eq!(MOUSE_CAPTURE_ON_SEQUENCE, ansi(EnableMouseCapture));
    assert_eq!(MOUSE_CAPTURE_OFF_SEQUENCE, ansi(DisableMouseCapture));
    assert!(ENTER_SEQUENCE.contains(MOUSE_CAPTURE_ON_SEQUENCE));
    assert!(RESTORE_SEQUENCE.starts_with(MOUSE_CAPTURE_OFF_SEQUENCE));
}

#[test]
fn quitting_via_q_restores_the_terminal_with_code_zero() {
    let r = run_in_pty(&bin_normal(), Attack::Keys(b"q"), false);
    assert_eq!(r.code, Some(0));
    check_terminal_restored(&r);
    println!("13.3 q: code 0, stty identical: {}", r.stty_before.trim());
}

#[test]
fn ctrl_c_as_a_key_restores_the_terminal() {
    let r = run_in_pty(&bin_normal(), Attack::Keys(b"\x03"), false);
    assert_eq!(r.code, Some(0));
    check_terminal_restored(&r);
}

#[test]
fn esc_key_restores_the_terminal_with_code_zero() {
    let r = run_in_pty(&bin_normal(), Attack::Keys(b"\x1b"), false);
    assert_eq!(r.code, Some(0));
    check_terminal_restored(&r);
}

#[test]
fn external_sigint_sigterm_and_sighup_restore_the_terminal() {
    for (signal, code) in [("INT", 130), ("TERM", 143), ("HUP", 129)] {
        let r = run_in_pty(&bin_normal(), Attack::Signal(signal), false);
        assert_eq!(r.code, Some(code), "SIG{signal}");
        check_terminal_restored(&r);
    }
}

#[test]
fn closing_pty_master_exits_promptly_without_spinning_cpu() {
    use std::os::unix::io::FromRawFd;
    use std::os::unix::process::CommandExt;

    for with_ctty in [false, true] {
        let tmp = TempDir::new();
        let transcript = copy_session(&tmp, "session_basic");
        let dir = tmp.path();

        let (mut master_fd, mut slave_fd) = (-1, -1);
        let mut ws = libc::winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: valid pointers for `openpty(3)` (`*mut winsize` on macOS, `*const winsize` on Linux).
        #[allow(clippy::unnecessary_mut_passed)]
        let rc = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut ws,
            )
        };
        assert_eq!(rc, 0, "openpty failed");
        // Mark master CLOEXEC so the child does not inherit the master side of its own PTY.
        // SAFETY: `master_fd` is a valid open file descriptor.
        assert_eq!(
            unsafe { libc::fcntl(master_fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0,
            "fcntl F_SETFD FD_CLOEXEC on master failed"
        );
        // SAFETY: `openpty` returned owned descriptors.
        let mut master = unsafe { std::fs::File::from_raw_fd(master_fd) };
        let slave_in = unsafe { std::fs::File::from_raw_fd(slave_fd) };
        let slave_out = slave_in.try_clone().expect("clone slave stdout");
        let slave_err = slave_in.try_clone().expect("clone slave stderr");

        let mut cmd = Command::new(bin_normal());
        cmd.arg("--file")
            .arg(&transcript)
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env_remove("NO_COLOR")
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));
        // SAFETY: only async-signal-safe syscalls (`setsid`, `ioctl`) run in `pre_exec`.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if with_ctty && libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().expect("spawn agent-manager in pty");

        // Read until the panel has taken over the terminal (ENTER_SEQUENCE).
        let mut captured = Vec::new();
        let mut chunk = [0u8; 4096];
        let wait_enter = Instant::now() + Duration::from_secs(10);
        while !String::from_utf8_lossy(&captured).contains(ENTER_SEQUENCE)
            && Instant::now() < wait_enter
        {
            let mut pfd = libc::pollfd {
                fd: std::os::unix::io::AsRawFd::as_raw_fd(&master),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: valid single `pollfd`.
            if unsafe { libc::poll(&mut pfd, 1, 50) } > 0 && pfd.revents & libc::POLLIN != 0 {
                match master.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => captured.extend_from_slice(&chunk[..n]),
                }
            }
        }
        assert!(
            String::from_utf8_lossy(&captured).contains(ENTER_SEQUENCE),
            "panel did not enter alt screen (with_ctty={with_ctty})"
        );
        // Drain initial frame output briefly so the process is settled in `event_loop::wait`.
        let drain_until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < drain_until {
            let mut pfd = libc::pollfd {
                fd: std::os::unix::io::AsRawFd::as_raw_fd(&master),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: valid single `pollfd`.
            if unsafe { libc::poll(&mut pfd, 1, 20) } > 0
                && pfd.revents & libc::POLLIN != 0
                && matches!(master.read(&mut chunk), Ok(0) | Err(_))
            {
                break;
            }
        }

        // Close the master PTY (simulating closing the terminal window / tab).
        drop(master);

        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(s) = child.try_wait().expect("try_wait") {
                break Some(s);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(20));
        };
        let status = status.unwrap_or_else(|| {
            panic!("agent-manager hung after PTY master closed (with_ctty={with_ctty})")
        });
        assert!(
            matches!(status.code(), Some(1 | 129)),
            "unexpected exit status {status:?} (with_ctty={with_ctty})"
        );
    }
}

#[test]
fn forced_panic_restores_the_terminal_before_the_message() {
    let bin = bin_with_test_panic();
    let r = run_in_pty(&bin, Attack::Nothing, true);
    assert!(
        matches!(r.code, Some(c) if c != 0),
        "exit code {:?}",
        r.code
    );
    check_terminal_restored_after_panic(&r);
    println!("13.3 panic: code {:?}, stty identical", r.code);
}

fn check_terminal_restored_after_panic(r: &Outcome) {
    check_mode_equal(r);
    let disabled = check_mouse_capture_disabled(r);
    let restore = r
        .output
        .find(RESTORE_SEQUENCE)
        .expect("restore sequence in the output");
    let message = r
        .output
        .find("forced panic")
        .expect("panic message in the output");
    assert!(
        disabled < message,
        "the message came out before disabling mouse capture: {:?}",
        r.output
    );
    assert!(
        restore < message,
        "the message came out before the restore: {:?}",
        r.output
    );
}
