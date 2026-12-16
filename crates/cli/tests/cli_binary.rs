//! Tasks 14.1 and 14.2: the `agent-manager` command line, as a process.

mod common;

use common::*;
use std::process::Command;

fn binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-manager"));
    cmd.env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME");
    cmd
}

#[test]
fn help_exits_with_zero_and_documents_the_configuration() {
    for flag in ["--help", "-h"] {
        let output = binary().arg(flag).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{flag}");
        let text = String::from_utf8_lossy(&output.stdout);
        for expected in [
            "frame_rate",
            "default 4",
            "config.toml",
            "XDG_CONFIG_HOME",
            "--headless",
            "--file",
            "--follow",
            "q, Esc, Ctrl+C",
            // 18.7: the unit of the CPU indicator in the title bar.
            "cpu N.N%",
            "percentage of one",
            "core",
        ] {
            assert!(text.contains(expected), "{flag}: missing {expected:?}");
        }
    }
}

#[test]
fn version_prints_name_and_version() {
    let output = binary().arg("--version").output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("agent-manager "), "{text}");
}

#[test]
fn unknown_argument_exits_with_two_and_shows_the_usage() {
    let output = binary().arg("--does-not-exist").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("unknown argument: --does-not-exist"),
        "{error}"
    );
    assert!(error.contains("usage: agent-manager"), "{error}");
    assert!(output.stdout.is_empty());
}

#[test]
fn panel_without_a_terminal_refuses_with_one_line_and_no_escape() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    // Input and output redirected (pipes): there is no interactive terminal.
    let output = binary()
        .arg("--file")
        .arg(&transcript)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path().join("config"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0));
    assert!(!output.stdout.contains(&0x1b), "escape no stdout");
    assert!(!output.stderr.contains(&0x1b), "escape no stderr");
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(error.trim_end().lines().count(), 1, "{error}");
    assert!(error.contains("interactive terminal"), "{error}");
}

#[test]
fn headless_redirected_keeps_working() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let output = binary()
        .args(["--headless", "--duration", "0.3", "--interval", "100"])
        .arg(&transcript)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("round 0:") && text.contains("measurement:"),
        "{text}"
    );
}

#[test]
fn launch_help_and_usage_errors() {
    let output = binary().args(["launch", "--help"]).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "agent-manager launch",
        "claude",
        "agy, antigravity",
        "opencode",
        "--height",
        "--no-follow",
        "--boxes-only",
        "--new-window",
        "--in-place",
        "--toggle-key",
        "--no-toggle-key",
        "--popup-key",
        "--no-popup-key",
        "--status-key",
        "--no-status-key",
        "--tmux-status",
        "--no-tmux-status",
        "--dry-run",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }

    let output = binary().args(["launch"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("missing agent"), "{err}");

    let output = binary().args(["launch", "unknown-cli"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("unknown agent: unknown-cli"), "{err}");

    let output = binary()
        .args(["launch", "--in-place", "--new-window", "claude"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("--in-place cannot be combined with --new-window"),
        "{err}"
    );

    let output = binary()
        .args(["launch", "--toggle-key", "a", "--no-toggle-key", "claude"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("--toggle-key cannot be combined with --no-toggle-key"),
        "{err}"
    );
}

#[test]
fn launch_dry_run_plans_outside_and_inside_tmux_for_all_agents() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    for name in ["tmux", "claude", "agy", "opencode"] {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let proj_dir = tmp.path().join("repo");
    fs::create_dir_all(&proj_dir).unwrap();

    // Outside tmux: Claude fresh launch injects --session-id and uses new-session + --logs + --tmux-auto-resize.
    let output = binary()
        .args(["launch", "--dry-run", "claude", "--", "--model", "opus"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("outside-tmux (new-session + attach)"),
        "{text}"
    );
    assert!(text.contains("new-session"), "{text}");
    assert!(text.contains("--session-id"), "{text}");
    assert!(text.contains("--model opus"), "{text}");
    assert!(text.contains("--logs"), "{text}");
    assert!(text.contains("--follow"), "{text}");
    assert!(text.contains("--tmux-auto-resize"), "{text}");
    assert!(text.contains("--tmux-agent-pane '<agent_pane>'"), "{text}");
    assert!(text.contains("--wait"), "{text}");
    assert!(text.contains("toggle_key: prefix + a"), "{text}");
    assert!(text.contains("bind-key -T prefix a run-shell -b"), "{text}");
    assert!(text.contains("popup_key: prefix + A"), "{text}");
    assert!(text.contains("term_key: prefix + t"), "{text}");
    assert!(
        text.contains("bind-key -T prefix t run-shell -b") && text.contains("tmux-term"),
        "{text}"
    );
    assert!(text.contains("status_key: prefix + b"), "{text}");
    assert!(
        text.contains("bind-key -T prefix b if-shell -F '#{==:#{status},off}' 'set-option status on' 'set-option status off'"),
        "{text}"
    );
    // Outside tmux enables the tmux status bar and live widget by default before splitting the footer.
    let status_line = text
        .lines()
        .find(|line| line.starts_with("tmux status:"))
        .unwrap_or_else(|| panic!("expected tmux status line in:\n{text}"));
    assert!(
        status_line.contains("set-option -t '<session_id>' status on"),
        "{status_line}"
    );
    assert!(!status_line.contains(" -g "), "{status_line}");
    assert!(!status_line.contains(" -s "), "{status_line}");
    let widget_line = text
        .lines()
        .find(|line| line.starts_with("tmux status widget:"))
        .unwrap_or_else(|| panic!("expected tmux status widget line in:\n{text}"));
    assert!(
        widget_line.contains("set-option -t '<session_id>' status-interval 2"),
        "{widget_line}"
    );
    assert!(
        widget_line.contains("set-option -t '<session_id>' status-left"),
        "{widget_line}"
    );
    assert!(widget_line.contains("◆ repo"), "{widget_line}");
    assert!(widget_line.contains("tmux-status --pane"), "{widget_line}");
    assert!(widget_line.contains("^b A"), "{widget_line}");
    let create_pos = text.find("tmux create:").unwrap();
    let status_pos = text.find("tmux status:").unwrap();
    let footer_pos = text.find("tmux footer:").unwrap();
    assert!(
        create_pos < status_pos && status_pos < footer_pos,
        "expected tmux status between create and footer:\n{text}"
    );

    // Outside tmux with `--no-tmux-status`: hides status bar on standalone session.
    let output = binary()
        .args(["launch", "--dry-run", "--no-tmux-status", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("outside-tmux (new-session + attach)"),
        "{text}"
    );
    assert!(
        text.contains("set-option -t '<session_id>' status off"),
        "{text}"
    );
    assert!(!text.contains("tmux status widget:"), "{text}");

    // `--no-follow`, `--no-toggle-key`, `--no-status-key`, and custom keys reflect cleanly in dry-run output.
    let output = binary()
        .args([
            "launch",
            "--dry-run",
            "--no-follow",
            "--no-toggle-key",
            "--no-status-key",
            "claude",
        ])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    let footer_line = text
        .lines()
        .find(|line| line.starts_with("tmux footer:"))
        .unwrap_or_else(|| panic!("expected tmux footer line in:\n{text}"));
    assert!(
        !footer_line.contains("--follow"),
        "expected --no-follow to omit --follow from footer:\n{footer_line}"
    );
    assert!(text.contains("toggle_key: disabled"), "{text}");
    assert!(text.contains("status_key: disabled"), "{text}");

    let output = binary()
        .args([
            "launch",
            "--dry-run",
            "--toggle-key",
            "M-m",
            "--status-key",
            "S",
            "claude",
        ])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("toggle_key: prefix + M-m"), "{text}");
    assert!(
        text.contains("bind-key -T prefix M-m run-shell -b"),
        "{text}"
    );
    assert!(text.contains("status_key: prefix + S"), "{text}");
    assert!(text.contains("bind-key -T prefix S if-shell -F"), "{text}");

    // Inside tmux: agy defaults to in-place split (same window) and --wait-new.
    let output = binary()
        .args([
            "launch",
            "--dry-run",
            "--height",
            "12",
            "--boxes-only",
            "agy",
        ])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("inside-tmux (in-place split + exec)"),
        "{text}"
    );
    assert!(!text.contains("tmux create:"), "{text}");
    assert!(text.contains("auto_resize=false"), "{text}");
    assert!(text.contains("--wait-new"), "{text}");
    assert!(text.contains("--follow"), "{text}");
    assert!(text.contains("--boxes-only"), "{text}");
    assert!(!text.contains("--logs"), "{text}");
    assert!(!text.contains("--tmux-auto-resize"), "{text}");
    assert!(
        text.contains("set-option -t '<session_id>' status on"),
        "{text}"
    );
    assert!(text.contains("tmux status widget:"), "{text}");
    assert!(
        !text.contains("set-option -t '<session_id>' status off"),
        "{text}"
    );

    // Inside tmux with `-w` / `--new-window`: opens a new tmux window and enables status widget.
    let output = binary()
        .args(["launch", "--dry-run", "-w", "agy"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("inside-tmux (new-window)"), "{text}");
    assert!(text.contains("tmux create:"), "{text}");
    assert!(text.contains("new-window"), "{text}");
    assert!(
        text.contains("set-option -t '<session_id>' status on"),
        "{text}"
    );
    assert!(
        !text.contains("set-option -t '<session_id>' status off"),
        "{text}"
    );

    // Inside tmux with `--no-tmux-status` and explicit `--in-place`: leaves session status untouched.
    let output = binary()
        .args([
            "launch",
            "--dry-run",
            "--no-tmux-status",
            "--in-place",
            "opencode",
            "-s",
            "ses_42",
        ])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("inside-tmux (in-place split + exec)"),
        "{text}"
    );
    assert!(text.contains("ExplicitSession(\"ses_42\")"), "{text}");
    assert!(!text.contains("tmux status:"), "{text}");
    assert!(!text.contains("tmux status widget:"), "{text}");
    assert!(
        !text.contains("set-option -t '<session_id>' status off"),
        "{text}"
    );

    // Missing agent binary fails with clear error (exit 1).
    let empty_bin = tmp.path().join("empty_bin");
    fs::create_dir_all(&empty_bin).unwrap();
    fs::write(empty_bin.join("tmux"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(empty_bin.join("tmux"), fs::Permissions::from_mode(0o755)).unwrap();
    let output = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &empty_bin)
        .env("HOME", tmp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("'claude' not found in PATH"), "{err}");
}

#[test]
fn waiting_discovery_claude_antigravity_and_opencode() {
    use chrono::{DateTime, Utc};
    use monitor::discovery::{
        Request, SourceChoice, WaitFilter, project_dir_name, snapshot_session_ids,
        try_resolve_waiting_all,
    };
    use std::collections::HashSet;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    let tmp = TempDir::new();
    let project = tmp.path().join("my-repo");
    fs::create_dir_all(&project).unwrap();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    // 1. Claude `--session <uuid> --wait`: returns None before transcript exists, then finds it
    //    even inside a separate worktree project directory.
    let claude_root = tmp.path().join("claude");
    let target_uuid = "11111111-2222-4333-8444-555555555555";
    let req_wait_uuid = Request {
        session: Some(target_uuid.to_owned()),
        project: Some(project.clone()),
        current_dir: project.clone(),
        ..Request::default()
    };
    let wait_existing = WaitFilter::default();
    assert_eq!(
        try_resolve_waiting_all(
            Some(&claude_root),
            None,
            None,
            SourceChoice::Claude,
            &req_wait_uuid,
            &wait_existing,
        )
        .unwrap(),
        None
    );

    let wt_proj_dir = claude_root
        .join("projects")
        .join(project_dir_name("/some/other/worktree"));
    fs::create_dir_all(&wt_proj_dir).unwrap();
    let transcript_path = wt_proj_dir.join(format!("{target_uuid}.jsonl"));
    fs::write(&transcript_path, "{\"type\":\"user\"}\n").unwrap();
    let found = try_resolve_waiting_all(
        Some(&claude_root),
        None,
        None,
        SourceChoice::Claude,
        &req_wait_uuid,
        &wait_existing,
    )
    .unwrap()
    .expect("should find pre-assigned Claude session once created");
    assert_eq!(found.session.as_str(), target_uuid);

    // 2. Claude `--wait-new` with exclude list ignores old session and binds to new session.
    let claude_proj_dir = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&claude_proj_dir).unwrap();
    fs::write(claude_proj_dir.join("old-sess.jsonl"), "{}\n").unwrap();

    let snap = snapshot_session_ids(
        Some(&claude_root),
        None,
        None,
        SourceChoice::Claude,
        &project,
    );
    assert_eq!(snap, vec!["old-sess"]);

    let req_proj = Request {
        project: Some(project.clone()),
        current_dir: project.clone(),
        ..Request::default()
    };
    let filter_new = WaitFilter {
        wait_new: true,
        after_ms: Some(now_ms),
        exclude_sessions: snap.into_iter().collect::<HashSet<_>>(),
    };
    assert_eq!(
        try_resolve_waiting_all(
            Some(&claude_root),
            None,
            None,
            SourceChoice::Claude,
            &req_proj,
            &filter_new,
        )
        .unwrap(),
        None
    );

    fs::write(claude_proj_dir.join("new-sess.jsonl"), "{}\n").unwrap();
    let found = try_resolve_waiting_all(
        Some(&claude_root),
        None,
        None,
        SourceChoice::Claude,
        &req_proj,
        &filter_new,
    )
    .unwrap()
    .expect("should detect new Claude session");
    assert_eq!(found.session.as_str(), "new-sess");

    // 3. Antigravity `--wait-new` excludes pre-existing conversation and matches new 1-turn conv.
    let agy_root = tmp.path().join("agy");
    let old_conv = "aaaaaaaa-0000-4000-8000-000000000001";
    let new_conv = "bbbbbbbb-0000-4000-8000-000000000002";
    let old_log_dir = agy_root
        .join("brain")
        .join(old_conv)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&old_log_dir).unwrap();
    fs::write(old_log_dir.join("transcript.jsonl"), "{}\n").unwrap();
    let ws = project.to_string_lossy();
    let old_hist = format!(
        "{{\"display\":\"hi\",\"timestamp\":{now_ms},\"workspace\":\"{ws}\",\"conversationId\":\"{old_conv}\"}}\n"
    );
    fs::write(agy_root.join("history.jsonl"), &old_hist).unwrap();

    let agy_snap = snapshot_session_ids(
        None,
        Some(&agy_root),
        None,
        SourceChoice::Antigravity,
        &project,
    );
    assert_eq!(agy_snap, vec![old_conv]);

    let agy_filter = WaitFilter {
        wait_new: true,
        after_ms: Some(now_ms),
        exclude_sessions: agy_snap.into_iter().collect::<HashSet<_>>(),
    };
    assert_eq!(
        try_resolve_waiting_all(
            None,
            Some(&agy_root),
            None,
            SourceChoice::Antigravity,
            &req_proj,
            &agy_filter,
        )
        .unwrap(),
        None
    );

    // Brand-new 1-turn conversation (history line omits conversationId).
    let new_log_dir = agy_root
        .join("brain")
        .join(new_conv)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&new_log_dir).unwrap();
    let now_rfc3339 = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let now_ms_2 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    fs::write(
        new_log_dir.join("transcript.jsonl"),
        format!(
            "{{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"{now_rfc3339}\",\"content\":\"hello brand new\"}}\n"
        ),
    )
    .unwrap();
    let mut combined_hist = old_hist;
    combined_hist.push_str(&format!(
        "{{\"display\":\"hello brand new\",\"timestamp\":{now_ms_2},\"workspace\":\"{ws}\"}}\n"
    ));
    fs::write(agy_root.join("history.jsonl"), combined_hist).unwrap();

    let found = try_resolve_waiting_all(
        None,
        Some(&agy_root),
        None,
        SourceChoice::Antigravity,
        &req_proj,
        &agy_filter,
    )
    .unwrap()
    .expect("should detect brand-new agy 1-turn conversation");
    assert_eq!(found.session.as_str(), new_conv);

    // 4. OpenCode snapshot + `--wait-new` against read-only SQLite DB.
    let oc_root = tmp.path().join("opencode");
    fs::create_dir_all(&oc_root).unwrap();
    let db_path = oc_root.join("opencode.db");
    let status = Command::new("sqlite3")
        .arg(&db_path)
        .arg(format!(
            "CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session VALUES ('ses_old', 'p1', NULL, 's1', '{ws}', 'Old', '1.0', {old_ts}, {old_ts});",
            old_ts = now_ms - 10_000,
        ))
        .status()
        .expect("run sqlite3");
    assert!(status.success());

    let oc_snap =
        snapshot_session_ids(None, None, Some(&oc_root), SourceChoice::OpenCode, &project);
    assert_eq!(oc_snap, vec!["ses_old"]);

    let oc_filter = WaitFilter {
        wait_new: true,
        after_ms: Some(now_ms),
        exclude_sessions: oc_snap.into_iter().collect::<HashSet<_>>(),
    };
    assert_eq!(
        try_resolve_waiting_all(
            None,
            None,
            Some(&oc_root),
            SourceChoice::OpenCode,
            &req_proj,
            &oc_filter,
        )
        .unwrap(),
        None
    );

    let status = Command::new("sqlite3")
        .arg(&db_path)
        .arg(format!(
            "INSERT INTO session VALUES ('ses_new', 'p1', NULL, 's2', '{ws}', 'New', '1.0', {ts}, {ts});",
            ts = now_ms + 500,
        ))
        .status()
        .expect("run sqlite3");
    assert!(status.success());

    let found = try_resolve_waiting_all(
        None,
        None,
        Some(&oc_root),
        SourceChoice::OpenCode,
        &req_proj,
        &oc_filter,
    )
    .unwrap()
    .expect("should detect new opencode session");
    assert_eq!(found.session.as_str(), "ses_new");
}

#[test]
fn panel_wait_mode_without_session_reaches_terminal_check_not_discovery_error() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    std::fs::create_dir_all(&claude_root).unwrap();

    let output = binary()
        .args([
            "--wait",
            "--logs",
            "--source",
            "claude",
            "--session",
            "11111111-2222-4333-8444-555555555555",
            "--root",
        ])
        .arg(&claude_root)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path().join("config"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("interactive terminal"),
        "expected terminal check rather than discovery error, got: {err}"
    );
}

#[test]
fn waiting_tui_transitions_to_live_session_when_transcript_appears() {
    use chrono::{DateTime, Utc};
    use monitor::discovery::{
        Request, SourceChoice, WaitFilter, project_dir_name, try_resolve_waiting_all,
    };
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
    use monitor::polling::POLL_INTERVAL;
    use monitor::tui::cpu_meter::Meter;
    use monitor::tui::event_loop::{
        Environment, Parameters, RuntimeOptions, WaitingInfo, run_waiting,
    };
    use monitor::tui::keys::Input as KeyInput;
    use monitor::tui::layout::View;
    use monitor::tui::theme::Theme;
    use monitor_domain::SessionPlatform;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::collections::VecDeque;
    use std::fs;
    use std::io;
    use std::time::Duration;

    struct ScriptedEnv {
        now: Duration,
        base: DateTime<Utc>,
        events: VecDeque<(Duration, KeyInput)>,
    }

    impl Environment for ScriptedEnv {
        fn now(&self) -> Duration {
            self.now
        }
        fn now_utc(&self) -> DateTime<Utc> {
            self.base + self.now
        }
        fn wait(&mut self, limit: Duration) -> io::Result<Option<KeyInput>> {
            assert!(
                self.now < Duration::from_secs(60),
                "scripted loop did not terminate"
            );
            let deadline = self.now + limit;
            match self.events.front() {
                Some((when, _)) if *when <= deadline => {
                    let (when, input) = self.events.pop_front().unwrap();
                    self.now = self.now.max(when);
                    Ok(Some(input))
                }
                _ => {
                    self.now = deadline;
                    Ok(None)
                }
            }
        }
    }

    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let project = tmp.path().join("repo");
    let proj_dir = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&project).unwrap();

    let session_uuid = "99999999-8888-4777-8666-555555555555";
    let transcript = proj_dir.join(format!("{session_uuid}.jsonl"));
    let request = Request {
        session: Some(session_uuid.to_owned()),
        project: Some(project.clone()),
        current_dir: project,
        ..Request::default()
    };
    let filter = WaitFilter::default();

    let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
    let mut env = ScriptedEnv {
        now: Duration::ZERO,
        base: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        events: VecDeque::from([(Duration::from_millis(800), KeyInput::character('q'))]),
    };
    let mut meter = Meter::new(|| None, Duration::from_secs(1));
    let params = Parameters {
        frame_rate: 4,
        theme: Theme::default(),
        config_warnings: Vec::new(),
        initial_view: View {
            boxes_only: false,
            hide_bars: true,
            border_info: true,
            ..View::default()
        },
    };
    let options = RuntimeOptions::default();

    let mut attempts = 0u32;
    let outcome = run_waiting::<_, _, _, io::Sink, _>(
        &mut terminal,
        &mut env,
        WaitingInfo::new(
            "claude",
            Some(SessionPlatform::ClaudeCode),
            "waiting for claude session...",
        ),
        || {
            attempts += 1;
            if attempts == 2 {
                // Simulate Claude creating its transcript on disk mid-wait.
                fs::write(
                    &transcript,
                    concat!(
                        "{\"type\":\"user\",\"timestamp\":\"2026-12-12T20:00:00Z\",\"sessionId\":\"99999999-8888-4777-8666-555555555555\",\"cwd\":\"/tmp/repo\",\"message\":{\"role\":\"user\",\"content\":\"hello from launch\"}}\n",
                        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-12T20:00:01Z\",\"sessionId\":\"99999999-8888-4777-8666-555555555555\",\"message\":{\"role\":\"assistant\",\"model\":\"claude-opus-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"attached live!\"}]}}\n"
                    ),
                )?;
            }
            let Some(chosen) = try_resolve_waiting_all(
                Some(&claude_root),
                None,
                None,
                SourceChoice::Claude,
                &request,
                &filter,
            )
            .map_err(|e| io::Error::other(e.to_string()))?
            else {
                return Ok(None);
            };
            Observer::start_for_session(
                &chosen,
                POLL_INTERVAL,
                STALENESS_INTERVAL,
                DEFAULT_LOG_CAP,
            )
            .map(Some)
        },
        &mut meter,
        &params,
        &options,
        None,
    )
    .unwrap();

    assert_eq!(outcome.code, 0);
    assert_eq!(attempts, 2, "probe should stop once attached");
    assert!(outcome.draws >= 2, "expected waiting draw + live draw");

    let buf = terminal.backend().buffer();
    let w = buf.area.width as usize;
    let screen: String = buf
        .content()
        .chunks(w.max(1))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !screen.contains("waiting for claude session..."),
        "waiting placeholder should be replaced after attach:\n{screen}"
    );
    assert!(
        screen.contains("attached live!") || screen.contains("opus-4.6"),
        "expected live transcript content after attach:\n{screen}"
    );
}

#[test]
fn tmux_toggle_handles_footer_agent_respawn_stale_pid_and_ordinary_panes() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let log_file = tmp.path().join("tmux.log");

    // Fake `tmux` script driven by env vars so we verify exact command sequences without a socket.
    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_TMUX_LOG"
case "$1" in
  display-message)
    fmt=""
    for arg in "$@"; do fmt="$arg"; done
    case "$fmt" in
      *"|#{@am_agent_pane}|"*)
        printf '%s\n' "$FAKE_STATE"
        ;;
      "#{@am_monitor_argv}")
        printf '%s\n' "$FAKE_ARGV"
        ;;
      "#{@am_cwd}")
        printf '%s\n' "$FAKE_CWD"
        ;;
      "#{pane_current_path}")
        printf '%s\n' "$FAKE_PANE_PATH"
        ;;
    esac
    ;;
  list-panes)
    printf '%b' "$FAKE_PANES"
    ;;
  split-window)
    printf '%s\n' "${FAKE_NEW_FOOTER:-%99}"
    ;;
esac
exit 0
"##,
    )
    .unwrap();
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    let run_case = |state: &str, panes: &str, argv: &str, cwd: &str, pane_path: &str| -> String {
        let _ = fs::remove_file(&log_file);
        let output = binary()
            .args(["tmux-toggle", "%10"])
            .env("PATH", &bin_dir)
            .env("FAKE_TMUX_LOG", &log_file)
            .env("FAKE_STATE", state)
            .env("FAKE_PANES", panes)
            .env("FAKE_ARGV", argv)
            .env("FAKE_CWD", cwd)
            .env("FAKE_PANE_PATH", pane_path)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read_to_string(&log_file).unwrap_or_default()
    };

    // Case 1: Focused on footer pane (`@am_agent_pane=%5 != %10`).
    let log = run_case("%10|@1|13|2000|%5|||", "", "", "", "");
    assert!(
        log.contains("set-option -pu -t %5 @am_footer_pane"),
        "{log}"
    );
    assert!(log.contains("select-pane -t %5"), "{log}");
    assert!(log.contains("kill-pane -t %10"), "{log}");

    // Case 2a: Focused on launched agent pane (`@am_agent_pane=%10`) with alive footer `%11`.
    let log = run_case("%10|@1|28|2000|%10|%11|13|2000", "%10\n%11\n", "", "", "");
    assert!(log.contains("kill-pane -t %11"), "{log}");
    assert!(
        log.contains("set-option -pu -t %10 @am_footer_pane"),
        "{log}"
    );
    assert!(!log.contains("split-window"), "{log}");

    // Case 2b: Focused on launched agent pane (`%10`), footer `%11` closed, `@am_watch_pid` alive (our own PID).
    let my_pid = std::process::id();
    let saved_argv = r#"["--source","claude","--project","/tmp/my proj","--logs","--wait"]"#;
    let log = run_case(
        &format!("%10|@1|40|{my_pid}|%10|%11|15|{my_pid}"),
        "%10\n",
        saved_argv,
        "/tmp/my proj",
        "/tmp/other",
    );
    assert!(log.contains("split-window -d -v -l 15 -t %10"), "{log}");
    assert!(
        log.contains("--source claude --project /tmp/my proj"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %99 remain-on-exit off"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %10 @am_footer_pane %99"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %99 @am_agent_pane %10"),
        "{log}"
    );
    assert!(log.contains("select-pane -t %10"), "{log}");

    // Case 2b -> stale dead PID (`999999` unlikely/dead -> use a reaped child PID for 100% determinism).
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    let dead_pid = child.id();
    let _ = child.wait();
    let log = run_case(
        &format!("%10|@1|40|{my_pid}|%10|%11|15|{dead_pid}"),
        "%10\n",
        saved_argv,
        "/tmp/old",
        "/tmp/current-dir",
    );
    assert!(
        log.contains("set-option -pu -t %10 @am_agent_pane"),
        "{log}"
    );
    assert!(
        log.contains("--source auto --project /tmp/current-dir --logs --log-lines 5 --wait --follow --tmux-auto-resize --tmux-agent-pane %10"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %10 @am_footer_pane %99"),
        "{log}"
    );

    // Case 3: Ordinary pane (no `@am_agent_pane`) spawns ad-hoc footer & stores metadata.
    let log = run_case(
        &format!("%10|@1|40|{my_pid}||||"),
        "%10\n",
        "",
        "",
        "/tmp/ordinary",
    );
    assert!(log.contains("split-window -d -v -l 13 -t %10"), "{log}");
    assert!(
        log.contains("--source auto --project /tmp/ordinary --logs --log-lines 5 --wait --follow --tmux-auto-resize --tmux-agent-pane %10"),
        "{log}"
    );
    assert!(log.contains(&format!("--watch-pid {my_pid}")), "{log}");
    assert!(
        log.contains("set-option -p -t %10 @am_agent_pane %10"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %99 @am_agent_pane %10"),
        "{log}"
    );
}

#[test]
fn launch_never_registers_pane_exited_hook_and_respects_existing_toggle_key() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let log_file = tmp.path().join("tmux.log");

    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_TMUX_LOG"
case "$1" in
  display-message)
    fmt=""
    target=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "-t" ]; then target="$arg"; fi
      prev="$arg"
      fmt="$arg"
    done
    if [ "$target" = "%stale" ]; then
      exit 1
    fi
    case "$fmt" in
      "#{pane_id} #{window_id} #{pane_height}")
        printf '%%7 @2 40\n'
        ;;
      "#{window_height}")
        printf '40\n'
        ;;
      "#{pane_dead}")
        printf '0\n'
        ;;
      "#{session_id}")
        printf '$4\n'
        ;;
    esac
    ;;
  show-options)
    case "$*" in
      *"status-right-length"*)
        printf '40\n'
        ;;
      *"status-right"*)
        printf '%%H:%%M\n'
        ;;
    esac
    ;;
  new-window)
    printf '@9 %%20 5555\n'
    ;;
  split-window)
    printf '%%21\n'
    ;;
  list-keys)
    if [ "$FAKE_KEY_BOUND" = "user" ]; then
      printf 'bind-key -T prefix a send-prefix\n'
      exit 0
    fi
    case "$*" in
      *"-T prefix t"*)
        printf 'bind-key    -T prefix       t                      clock-mode\n'
        exit 0
        ;;
    esac
    exit 1
    ;;
  source-file)
    /bin/cat "$2" >> "$FAKE_TMUX_LOG"
    ;;
esac
exit 0
"##,
    )
    .unwrap();
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_claude = bin_dir.join("claude");
    fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();

    let proj_dir = tmp.path().join("repo");
    fs::create_dir_all(&proj_dir).unwrap();

    // 1. Inside tmux default (`in-place`) with stale `$TMUX_PANE=%stale`:
    //    falls back to active pane `%7`, registers zero `pane-exited` hooks, stores `@am_*`,
    //    and binds `prefix + a` when unbound.
    let output = binary()
        .args(["launch", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .env("TMUX_PANE", "%stale")
        .env("FAKE_TMUX_LOG", &log_file)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        !log.contains("pane-exited"),
        "must never register pane-exited hook:\n{log}"
    );
    assert!(
        !log.contains("window-resized"),
        "in-place must not install window-resized hook:\n{log}"
    );
    assert!(log.contains("split-window -d -v -l 13 -t %7"), "{log}");
    assert!(log.contains("--tmux-agent-pane %7"), "{log}");
    assert!(
        log.contains("set-option -p -t %7 @am_agent_pane %7"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %7 @am_footer_pane %21"),
        "{log}"
    );
    assert!(
        log.contains("set-option -p -t %21 @am_agent_pane %7"),
        "{log}"
    );
    assert!(log.contains("bind-key -T prefix a run-shell -b"), "{log}");
    assert!(log.contains("bind-key -T prefix A run-shell -b"), "{log}");
    assert!(log.contains("bind-key -T prefix S-a run-shell -b"), "{log}");
    assert!(log.contains("bind-key -T prefix S-A run-shell -b"), "{log}");
    assert!(
        log.contains("bind-key -T prefix b if-shell -F #{==:#{status},off} set-option status on set-option status off"),
        "{log}"
    );
    assert!(log.contains("set-option -t '$4' status on"), "{log}");
    assert!(
        log.contains("set-option -t '$4' status-interval 2"),
        "{log}"
    );
    assert!(
        log.contains("set-option -t '$4' status-right \"#[fg=colour252,bg=colour235] #("),
        "{log}"
    );
    assert!(log.contains("tmux-status --pane"), "{log}");
    assert!(log.contains("#[default] %H:%M"), "{log}");
    assert!(log.contains("set-option -p -t %7 @am_memory off"), "{log}");
    assert!(
        log.contains("set-option -t '$4' status-right-length 160"),
        "{log}"
    );
    assert!(
        log.contains("set-option -as terminal-features ',*:hyperlinks'"),
        "{log}"
    );
    assert!(log.contains("set-option -t '$4' mouse on"), "{log}");
    assert!(
        log.contains("bind-key -n C-MouseDown1Pane run-shell -b"),
        "{log}"
    );
    assert!(
        log.contains("bind-key -T copy-mode-vi o run-shell -b"),
        "{log}"
    );
    assert!(
        log.contains("bind-key -T prefix t run-shell -b '") && log.contains("tmux-term -c"),
        "expected prefix + t persistent terminal popup to bind over stock clock-mode:\n{log}"
    );

    // 2. Inside tmux `-w` (`new-window`) when user already bound `prefix + a`:
    //    never clobbers user's binding, and never installs `pane-exited` hooks (even with `-H 12`).
    let _ = fs::remove_file(&log_file);
    let output = binary()
        .args(["launch", "-w", "-H", "12", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_KEY_BOUND", "user")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        !log.contains("pane-exited"),
        "must never register pane-exited hook:\n{log}"
    );
    assert!(log.contains("set-hook -w -t @9 window-resized"), "{log}");
    assert!(log.contains("--tmux-agent-pane %20"), "{log}");
    assert!(
        !log.contains("bind-key -T prefix a"),
        "must not clobber existing user binding on default key:\n{log}"
    );
    assert!(
        !log.contains("bind-key -n C-MouseDown1Pane"),
        "must not clobber existing user binding on C-MouseDown1Pane:\n{log}"
    );
    assert!(
        !log.contains("bind-key -T copy-mode-vi o"),
        "must not clobber existing user binding on copy-mode-vi o:\n{log}"
    );
    assert!(
        !log.contains("bind-key -T prefix t"),
        "must not clobber custom user binding on prefix + t:\n{log}"
    );
}

#[test]
fn wait_new_ignores_updated_older_sessions_when_unexcluded_across_all_platforms() {
    use chrono::{DateTime, Duration as ChronoDuration, Utc};
    use monitor::discovery::{
        Request, SourceChoice, WaitFilter, project_dir_name, try_resolve_waiting_all,
    };
    use std::collections::HashSet;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    let tmp = TempDir::new();
    let project = tmp.path().join("shared-dir");
    fs::create_dir_all(&project).unwrap();
    let ws = project.to_string_lossy().into_owned();

    let now_utc = DateTime::<Utc>::from(SystemTime::now());
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let old_utc = (now_utc - ChronoDuration::seconds(60)).to_rfc3339();
    let fresh_utc = now_utc.to_rfc3339();

    let req = Request {
        project: Some(project.clone()),
        current_dir: project.clone(),
        ..Request::default()
    };
    // Simulate a pre-existing session that was NOT in `exclude_sessions` (e.g., past the
    // 64-item cap or unlinked turn 1), while another sentinel ID makes `exclude_sessions` non-empty.
    let filter = WaitFilter {
        wait_new: true,
        after_ms: Some(now_ms),
        exclude_sessions: HashSet::from(["some-other-preexisting".to_owned()]),
    };

    // 1. Antigravity: pre-existing conversation created 60s ago receives a new write (mtime = now)
    //    -> MUST NOT be matched; only the brand-new conversation created at now matches.
    let agy_root = tmp.path().join("agy");
    let old_conv = "aaaaaaaa-0000-4000-8000-000000000010";
    let new_conv = "bbbbbbbb-0000-4000-8000-000000000020";
    let old_logs = agy_root
        .join("brain")
        .join(old_conv)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&old_logs).unwrap();
    fs::write(
        old_logs.join("transcript.jsonl"),
        format!(
            "{{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"{old_utc}\",\"content\":\"old session\"}}\n\
             {{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{fresh_utc}\"}}\n"
        ),
    )
    .unwrap();
    let old_hist = format!(
        "{{\"display\":\"old session\",\"timestamp\":{old_ms},\"workspace\":\"{ws}\",\"conversationId\":\"{old_conv}\"}}\n",
        old_ms = now_ms - 60_000,
    );
    fs::write(agy_root.join("history.jsonl"), &old_hist).unwrap();

    assert_eq!(
        try_resolve_waiting_all(
            None,
            Some(&agy_root),
            None,
            SourceChoice::Antigravity,
            &req,
            &filter,
        )
        .unwrap(),
        None,
        "updated pre-existing Antigravity session must not match --wait-new"
    );

    let new_logs = agy_root
        .join("brain")
        .join(new_conv)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&new_logs).unwrap();
    fs::write(
        new_logs.join("transcript.jsonl"),
        format!(
            "{{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"{fresh_utc}\",\"content\":\"brand new session\"}}\n"
        ),
    )
    .unwrap();
    fs::write(
        agy_root.join("history.jsonl"),
        format!(
            "{old_hist}{{\"display\":\"brand new session\",\"timestamp\":{now_ms},\"workspace\":\"{ws}\",\"conversationId\":\"{new_conv}\"}}\n"
        ),
    )
    .unwrap();

    let found_agy = try_resolve_waiting_all(
        None,
        Some(&agy_root),
        None,
        SourceChoice::Antigravity,
        &req,
        &filter,
    )
    .unwrap()
    .expect("should match brand-new Antigravity session");
    assert_eq!(found_agy.session.as_str(), new_conv);

    // 2. Claude: pre-existing transcript with old first timestamp updated at now -> ignored;
    //    brand-new transcript created at now -> matched.
    let claude_root = tmp.path().join("claude");
    let claude_proj = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&claude_proj).unwrap();
    fs::write(
        claude_proj.join("old-claude.jsonl"),
        format!(
            "{{\"type\":\"user\",\"timestamp\":\"{old_utc}\"}}\n\
             {{\"type\":\"assistant\",\"timestamp\":\"{fresh_utc}\"}}\n"
        ),
    )
    .unwrap();
    assert_eq!(
        try_resolve_waiting_all(
            Some(&claude_root),
            None,
            None,
            SourceChoice::Claude,
            &req,
            &filter,
        )
        .unwrap(),
        None,
        "updated pre-existing Claude session must not match --wait-new"
    );

    fs::write(
        claude_proj.join("new-claude.jsonl"),
        format!("{{\"type\":\"user\",\"timestamp\":\"{fresh_utc}\"}}\n"),
    )
    .unwrap();
    let found_claude = try_resolve_waiting_all(
        Some(&claude_root),
        None,
        None,
        SourceChoice::Claude,
        &req,
        &filter,
    )
    .unwrap()
    .expect("should match brand-new Claude session");
    assert_eq!(found_claude.session.as_str(), "new-claude");

    // 3. OpenCode: pre-existing session created 60s ago with `time_updated = now` -> ignored;
    //    brand-new session with `time_created = now` -> matched.
    let oc_root = tmp.path().join("opencode");
    fs::create_dir_all(&oc_root).unwrap();
    let db_path = oc_root.join("opencode.db");
    let status = Command::new("sqlite3")
        .arg(&db_path)
        .arg(format!(
            "CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session VALUES ('ses_old_active', 'p1', NULL, 's1', '{ws}', 'Old Active', '1.0', {old_ms}, {now_ms});",
            old_ms = now_ms - 60_000,
        ))
        .status()
        .expect("run sqlite3");
    assert!(status.success());
    assert_eq!(
        try_resolve_waiting_all(
            None,
            None,
            Some(&oc_root),
            SourceChoice::OpenCode,
            &req,
            &filter,
        )
        .unwrap(),
        None,
        "updated pre-existing OpenCode session must not match --wait-new"
    );

    let status = Command::new("sqlite3")
        .arg(&db_path)
        .arg(format!(
            "INSERT INTO session VALUES ('ses_brand_new', 'p1', NULL, 's2', '{ws}', 'Brand New', '1.0', {now_ms}, {now_ms});"
        ))
        .status()
        .expect("run sqlite3");
    assert!(status.success());
    let found_oc = try_resolve_waiting_all(
        None,
        None,
        Some(&oc_root),
        SourceChoice::OpenCode,
        &req,
        &filter,
    )
    .unwrap()
    .expect("should match brand-new OpenCode session");
    assert_eq!(found_oc.session.as_str(), "ses_brand_new");
}

#[test]
fn tmux_status_binary_reports_session_and_memory_info_read_only() {
    use memory::{
        CreateHandoffInput, Kind, MemoryStore, Scope, WritePageInput, resolve_project_id,
    };
    use monitor::discovery::project_dir_name;
    use std::fs;

    let tmp = TempDir::new();
    let project = tmp.path().join("repo");
    fs::create_dir_all(&project).unwrap();

    let claude_root = tmp.path().join("claude");
    let proj_sessions = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&proj_sessions).unwrap();

    let session_id = "abcdef12-3456-4789-8abc-def012345678";
    let transcript = proj_sessions.join(format!("{session_id}.jsonl"));
    let lines = [
        format!(
            r#"{{"type":"user","timestamp":"2026-12-13T12:00:00Z","sessionId":"{session_id}","cwd":"{}","gitBranch":"feat/taskbar","message":{{"role":"user","content":"Check memory"}}}}"#,
            project.display()
        ),
        format!(
            r#"{{"type":"custom-title","sessionId":"{session_id}","customTitle":"tmux-info"}}"#
        ),
        r#"{"type":"assistant","timestamp":"2026-12-13T12:00:01Z","message":{"id":"msg_1","model":"claude-opus-4-6","usage":{"input_tokens":12000,"output_tokens":450,"cache_read_input_tokens":30000,"cache_creation_input_tokens":0},"content":[{"type":"tool_use","id":"tu_1","name":"mcp__agent-memory__memory_brief","input":{}}]}}"#.to_owned(),
        r#"{"type":"assistant","timestamp":"2026-12-13T12:00:02Z","message":{"id":"msg_2","model":"claude-opus-4-6","usage":{"input_tokens":500,"output_tokens":200,"cache_read_input_tokens":0,"cache_creation_input_tokens":0},"content":[{"type":"tool_use","id":"tu_2","name":"mcp__agent-memory__memory_read","input":{"ref":"project:notes/arch.md"}}]}}"#.to_owned(),
        r#"{"type":"system","subtype":"turn_duration","timestamp":"2026-12-13T12:00:03Z","durationMs":2000}"#.to_owned(),
    ];
    fs::write(&transcript, format!("{}\n", lines.join("\n"))).unwrap();

    let vault_dir = tmp.path().join("vault");
    let store = MemoryStore::open(&vault_dir).unwrap();
    let pid = resolve_project_id(&project);
    for (slug, kind) in [("arch", Kind::Note), ("adr-1", Kind::Decision)] {
        store
            .write_page(
                &pid,
                WritePageInput {
                    scope: Scope::Project,
                    kind,
                    slug: slug.to_owned(),
                    title: slug.to_owned(),
                    summary: "Summary".to_owned(),
                    body: "Body".to_owned(),
                    tags: vec![],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
    }
    store
        .write_page(
            &pid,
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Rule,
                slug: "style".to_owned(),
                title: "Style".to_owned(),
                summary: "Summary".to_owned(),
                body: "Body".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .create_handoff(
            &pid,
            CreateHandoffInput {
                title: "Next step".to_owned(),
                summary: "Finish wiring".to_owned(),
                next_steps: vec![],
                files: vec![],
                from_agent: Some("claude".to_owned()),
            },
        )
        .unwrap();

    // 1. Default output includes agent flow + session metadata + memory summary.
    let out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--root",
            &claude_root.to_string_lossy(),
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault_dir.to_string_lossy(),
            "--color",
            "none",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(line, "claude ○ · 43.2k tok │ mem ✓ · ↓1 · 3 notes ⚑1");

    // 2. `--no-memory` omits memory segment, keeps session metadata.
    let out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--root",
            &claude_root.to_string_lossy(),
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault_dir.to_string_lossy(),
            "--color",
            "none",
            "--no-memory",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(line, "claude ○ · 43.2k tok");

    // 3. `--no-session` omits session metadata, keeps memory segment.
    let out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--root",
            &claude_root.to_string_lossy(),
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &vault_dir.to_string_lossy(),
            "--color",
            "none",
            "--no-session",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(line, "claude ○ │ mem ✓ · ↓1 · 3 notes ⚑1");

    // 4. `--no-session --no-memory` emits pure compact agent flow.
    let out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--root",
            &claude_root.to_string_lossy(),
            "--project",
            &project.to_string_lossy(),
            "--color",
            "none",
            "--no-session",
            "--no-memory",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(line, "claude ○");

    // 5. Missing vault directory is never created by `tmux-status`.
    let missing_vault = tmp.path().join("never-created-vault");
    let out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--root",
            &claude_root.to_string_lossy(),
            "--project",
            &project.to_string_lossy(),
            "--vault",
            &missing_vault.to_string_lossy(),
            "--color",
            "none",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        !missing_vault.exists(),
        "tmux-status must remain strictly read-only and never create vault dirs"
    );
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(line, "claude ○ · 43.2k tok │ mem ✓ · ↓1");
}

#[test]
fn launch_preserves_caller_profile_over_stale_tmux_server_env() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let log_file = tmp.path().join("tmux.log");

    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_TMUX_LOG"
case "$1" in
  show-environment)
    if [ "$2" = "-g" ]; then
      printf 'HOME=%s\n' "$FAKE_HOME"
      printf 'ACTIVE_PROFILE=issuerdirect\n'
      printf 'GIT_SSH_COMMAND=ssh -i /Users/dev/.ssh/issuerdirect -o IdentitiesOnly=yes\n'
      printf 'KUBECONFIG=/Users/dev/.kube/sessions/issuerdirect.51344\n'
      printf 'AWS_ACCESS_KEY_ID=AKIASTALE\n'
    else
      printf 'ACTIVE_PROFILE=issuerdirect\n'
      printf 'SESSION_ONLY_STALE=oldval\n'
    fi
    ;;
  new-session)
    printf '$9 @9 %%30 7777\n'
    ;;
  new-window)
    printf '@10 %%31 7778\n'
    ;;
  split-window)
    printf '%%32\n'
    ;;
  display-message)
    case "$*" in
      *"#{pane_dead}"*) printf '0\n' ;;
      *"#{window_height}"*) printf '40\n' ;;
      *"#{session_id}"*) printf '$4\n' ;;
    esac
    ;;
  show-options)
    case "$*" in
      *"prefix"*) printf 'C-b\n' ;;
      *"status-right-length"*) printf '160\n' ;;
    esac
    ;;
  list-keys)
    exit 1
    ;;
  source-file)
    if [ -n "$2" ] && [ -f "$2" ]; then
      /bin/cat "$2" >> "$FAKE_TMUX_LOG"
    fi
    ;;
  attach-session)
    exit 0
    ;;
esac
exit 0
"##,
    )
    .unwrap();
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_claude = bin_dir.join("claude");
    fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();

    let proj_dir = tmp.path().join("repo");
    fs::create_dir_all(&proj_dir).unwrap();

    // 1. Outside tmux (`new-session`): forwards caller's personal profile via `-e`,
    //    unsets stale server vars via `/usr/bin/env -u`, and syncs session-scoped
    //    `set-environment -t $9` (never `-g`).
    let output = binary()
        .args(["launch", "claude"])
        .current_dir(&proj_dir)
        .env_clear()
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("FAKE_HOME", tmp.path())
        .env("FAKE_TMUX_LOG", &log_file)
        .env("ACTIVE_PROFILE", "personal")
        .env("GIT_AUTHOR_EMAIL", "me@personal.dev")
        .env("GH_TOKEN", "ghp_supersecret_token_value")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    let new_sess_line = log
        .lines()
        .find(|l| l.starts_with("new-session "))
        .unwrap_or_else(|| panic!("expected new-session call in:\n{log}"));
    assert!(
        new_sess_line.contains("-e ACTIVE_PROFILE=personal"),
        "{new_sess_line}"
    );
    assert!(
        new_sess_line.contains("-e GIT_AUTHOR_EMAIL=me@personal.dev"),
        "{new_sess_line}"
    );
    assert!(
        new_sess_line.contains("-e GH_TOKEN=ghp_supersecret_token_value"),
        "{new_sess_line}"
    );
    assert!(
        new_sess_line
            .contains("/usr/bin/env -u AWS_ACCESS_KEY_ID -u GIT_SSH_COMMAND -u KUBECONFIG"),
        "{new_sess_line}"
    );
    assert!(
        log.contains("set-environment -t $9 -- ACTIVE_PROFILE personal"),
        "{log}"
    );
    assert!(
        log.contains("set-option -t '$9' set-titles on")
            && log.contains(
                "set-option -t '$9' set-titles-string \"personal:#{?#{!=:#{@am_session_title},},#{@am_session_title},repo}\""
            ),
        "expected Ghostty/terminal title option with ACTIVE_PROFILE prefix:\n{log}"
    );
    assert!(
        log.contains("set-environment -t $9 -- GIT_AUTHOR_EMAIL me@personal.dev"),
        "{log}"
    );
    assert!(
        log.contains("set-environment -t $9 -r -- GIT_SSH_COMMAND"),
        "{log}"
    );
    assert!(
        log.contains("set-environment -t $9 -r -- KUBECONFIG"),
        "{log}"
    );
    assert!(
        log.contains("set-environment -t $9 -r -- AWS_ACCESS_KEY_ID"),
        "{log}"
    );
    assert!(
        !log.contains("set-environment -g"),
        "must never mutate global tmux server environment:\n{log}"
    );

    // 2. Outside tmux `--dry-run`: shows env_sync summary and redacts sensitive token values.
    let _ = fs::remove_file(&log_file);
    let dry = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env_clear()
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("FAKE_HOME", tmp.path())
        .env("FAKE_TMUX_LOG", &log_file)
        .env("ACTIVE_PROFILE", "personal")
        .env("GH_TOKEN", "ghp_supersecret_token_value")
        .output()
        .unwrap();
    assert_eq!(dry.status.code(), Some(0));
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("env_sync:"), "{dry_out}");
    assert!(dry_out.contains("ACTIVE_PROFILE=personal"), "{dry_out}");
    assert!(dry_out.contains("GH_TOKEN=<redacted>"), "{dry_out}");
    assert!(
        !dry_out.contains("ghp_supersecret_token_value"),
        "dry-run must redact sensitive env values:\n{dry_out}"
    );
    assert!(dry_out.contains("-u GIT_SSH_COMMAND"), "{dry_out}");

    // 3. Inside tmux `-w` (`new-window`): forwards caller profile and unsets stale global + session
    //    vars on the new window without mutating the existing shared session via `set-environment`.
    let _ = fs::remove_file(&log_file);
    let win = binary()
        .args(["launch", "-w", "claude"])
        .current_dir(&proj_dir)
        .env_clear()
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("FAKE_HOME", tmp.path())
        .env("FAKE_TMUX_LOG", &log_file)
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .env("ACTIVE_PROFILE", "personal")
        .output()
        .unwrap();
    assert_eq!(
        win.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&win.stderr)
    );
    let win_log = fs::read_to_string(&log_file).unwrap();
    let new_win_line = win_log
        .lines()
        .find(|l| l.starts_with("new-window "))
        .unwrap_or_else(|| panic!("expected new-window call in:\n{win_log}"));
    assert!(
        new_win_line.contains("-e ACTIVE_PROFILE=personal"),
        "{new_win_line}"
    );
    assert!(
        new_win_line.contains("-u GIT_SSH_COMMAND"),
        "{new_win_line}"
    );
    assert!(
        new_win_line.contains("-u SESSION_ONLY_STALE"),
        "{new_win_line}"
    );
    assert!(
        !win_log.contains("set-environment"),
        "new-window must not mutate existing shared session env:\n{win_log}"
    );
    assert!(
        win_log.contains("set-option -p -t %31 @am_env_sync"),
        "new-window must record per-pane @am_env_sync for tmux-term:\n{win_log}"
    );
}

#[test]
fn launch_claude_dry_run_forwards_and_pins_claude_config_dir() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    let proj_dir = tmp.path().join("work/pravaler");
    let profile_dir = tmp.path().join(".claude-pravaler");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&profile_dir).unwrap();

    for name in ["tmux", "claude"] {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("CLAUDE_CONFIG_DIR", &profile_dir)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let profile_str = profile_dir.to_string_lossy();
    let footer_line = stdout
        .lines()
        .find(|l| l.starts_with("tmux footer:"))
        .unwrap_or_else(|| panic!("expected tmux footer line in:\n{stdout}"));
    assert!(
        footer_line.contains(&format!("CLAUDE_CONFIG_DIR={profile_str}")),
        "expected CLAUDE_CONFIG_DIR forwarded to footer:\n{footer_line}"
    );
    assert!(
        footer_line.contains(&format!("--root {profile_str}")),
        "expected --root pinned to CLAUDE_CONFIG_DIR in footer monitor args:\n{footer_line}"
    );
}

#[test]
fn tmux_open_launches_glow_popup_handles_missing_glow_and_ignores_non_md() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    let proj_dir = tmp.path().join("repo");
    let log_file = tmp.path().join("tmux.log");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();

    let md_file = proj_dir.join("NOTES.MD");
    fs::write(&md_file, "# Hello Markdown\n").unwrap();

    // Fake tmux records its argv into tmux.log and simulates unbound root Escape + session ID.
    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        format!(
            r##"#!/bin/sh
printf '%s\n' "$*" >> "{}"
case "$1" in
  list-keys) exit 1 ;;
  new-session) printf '$77\n' ;;
esac
exit 0
"##,
            log_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Without `glow` in PATH: notifies the tmux status line via `display-message` and exits 0.
    let out = binary()
        .args([
            "tmux-open",
            "-c",
            "/dev/ttys009",
            "--hyperlink",
            &format!("file://{}#L1-L5", md_file.display()),
            "--cwd",
            &proj_dir.to_string_lossy(),
        ])
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let logged = fs::read_to_string(&log_file).unwrap();
    assert!(
        logged.contains("display-message -c /dev/ttys009") && logged.contains("glow not found"),
        "expected display-message notice when glow is missing:\n{logged}"
    );
    fs::write(&log_file, "").unwrap();

    // 2. With `glow` in PATH: creates a transient `am-md-*` session running `glow -p`,
    //    ensures `Esc` popup-close binding, attaches in `display-popup -E`, and cleans up on exit.
    let fake_glow = bin_dir.join("glow");
    fs::write(&fake_glow, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_glow, fs::Permissions::from_mode(0o755)).unwrap();

    let out = binary()
        .args([
            "tmux-open",
            "-c",
            "/dev/ttys009",
            "--word",
            "NOTES.MD:12",
            "--cwd",
            &proj_dir.to_string_lossy(),
            "-W",
            "90%",
            "-H",
            "80%",
        ])
        .env("PATH", &bin_dir)
        .env("TMUX", "/tmp/tmux-501/default,123,0")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let logged = fs::read_to_string(&log_file).unwrap();
    assert!(
        logged.contains("bind-key -n Escape if-shell -F #{m:am-term-*,#{session_name}}")
            && logged.contains("@am_term_esc_armed")
            && logged.contains("tmux-term --disarm-escape"),
        "expected double-Esc popup-close binding:\n{logged}"
    );
    assert!(
        logged.contains("new-session -d -P -F #{session_id} -s am-md-")
            && logged.contains(&format!(
                "-- {} -p {}",
                fake_glow.display(),
                md_file.display()
            )),
        "expected transient am-md-* session running glow -p:\n{logged}"
    );
    assert!(
        logged.contains("display-popup -E -c /dev/ttys009 -w 90% -h 80% -T  NOTES.MD · Esc close ")
            && logged.contains("attach-session -t =am-md-"),
        "unexpected display-popup attach invocation:\n{logged}"
    );
    assert!(
        logged.contains("kill-session -t $77"),
        "expected transient am-md-* session cleanup:\n{logged}"
    );
    fs::write(&log_file, "").unwrap();

    // 3. Non-Markdown link is ignored silently without invoking tmux at all.
    let out = binary()
        .args([
            "tmux-open",
            "--hyperlink",
            "https://example.com/index.html",
            "--cwd",
            &proj_dir.to_string_lossy(),
        ])
        .env("PATH", &bin_dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let logged = fs::read_to_string(&log_file).unwrap();
    assert!(
        logged.is_empty(),
        "expected non-markdown click to be ignored, got:\n{logged}"
    );
}

#[test]
fn launch_dry_run_reports_builtin_and_user_override_tmux_conf_template() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    let proj_dir = tmp.path().join("repo");
    let xdg_dir = tmp.path().join("xdg");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&xdg_dir).unwrap();

    for name in ["tmux", "claude"] {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("tmux config: built-in template"),
        "{stdout}"
    );
    assert!(stdout.contains("md_open: Ctrl+Click"), "{stdout}");

    let override_path = xdg_dir.join("agent-manager").join("tmux.conf");
    fs::create_dir_all(override_path.parent().unwrap()).unwrap();
    fs::write(&override_path, "set-option -t '{{session_id}}' mouse on\n").unwrap();

    let out = binary()
        .args(["launch", "--dry-run", "claude"])
        .current_dir(&proj_dir)
        .env("PATH", &bin_dir)
        .env("HOME", tmp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!(
            "tmux config: user override ({})",
            override_path.display()
        )),
        "{stdout}"
    );
}

#[test]
fn tmux_term_creates_persistent_profile_session_reattaches_and_detaches() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let bin_dir = tmp.path().join("bin");
    let proj_dir = tmp.path().join("infra");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();
    let log_file = tmp.path().join("tmux.log");

    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_TMUX_LOG"
case "$1" in
  display-message)
    case "$*" in
      *"#{session_id}|#{session_name}|#{pane_id}"*)
        if [ "$FAKE_MODE" = "inside_scratch" ]; then
          printf '$99|am-term-s4-p31|%%99|/tmp/infra|||\n'
        elif [ "$FAKE_MODE" = "footer" ] && [ "$3" = "-t" ] && [ "$4" = "%32" ]; then
          printf '$4|work|%%32|%s|%%31||\n' "$FAKE_PROJ"
        else
          printf '$4|work|%%31|%s|%%31||%s\n' "$FAKE_PROJ" "$FAKE_PROJ"
        fi
        ;;
      *"#{@am_env_sync}"*)
        printf '{"set_vars":[["ACTIVE_PROFILE","pravaler"],["KUBECONFIG","/kube/pravaler"]],"unset_vars":["STALE_GLOBAL"]}\n'
        ;;
      *"#{socket_path}"*)
        printf '/tmp/tmux-501/custom\n'
        ;;
    esac
    ;;
  show-environment)
    if [ "$2" = "-g" ]; then
      printf 'ACTIVE_PROFILE=issuerdirect\nSTALE_GLOBAL=old\n'
    else
      printf 'SESSION_ONLY=yes\n'
    fi
    ;;
  show-options)
    case "$*" in
      *"default-shell"*) printf '/bin/zsh\n' ;;
      *"prefix"*) printf 'C-b\n' ;;
    esac
    ;;
  has-session)
    if [ "$FAKE_SCRATCH_EXISTS" = "1" ]; then
      exit 0
    fi
    exit 1
    ;;
  new-session)
    printf '$99\n'
    ;;
  display-popup|set-environment|set-option|detach-client)
    exit 0
    ;;
esac
exit 0
"##,
    )
    .unwrap();
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. First press from footer pane (`%32`): resolves paired agent pane (`%31`),
    //    creates persistent scratch session `am-term-s4-p31` inheriting host session +
    //    `@am_env_sync` overlay (`pravaler` overriding global `issuerdirect`), configures
    //    `status off` + `detach-on-destroy on`, and attaches inside `display-popup -E`.
    let out = binary()
        .args(["tmux-term", "-c", "/dev/ttys004", "%32"])
        .env("PATH", &bin_dir)
        .env("TMUX", "/tmp/tmux-501/custom,123,4")
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_PROJ", &proj_dir)
        .env("FAKE_MODE", "footer")
        .env("FAKE_SCRATCH_EXISTS", "0")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    let create_line = log
        .lines()
        .find(|l| l.starts_with("new-session "))
        .unwrap_or_else(|| panic!("expected scratch new-session in:\n{log}"));
    assert!(create_line.contains("-s am-term-s4-p31"), "{create_line}");
    assert!(
        create_line.contains("-e ACTIVE_PROFILE=pravaler"),
        "{create_line}"
    );
    assert!(
        create_line.contains("-e KUBECONFIG=/kube/pravaler"),
        "{create_line}"
    );
    assert!(create_line.contains("-e SESSION_ONLY=yes"), "{create_line}");
    assert!(
        create_line.contains("/usr/bin/env -u STALE_GLOBAL /bin/zsh"),
        "{create_line}"
    );
    assert!(
        log.contains("set-environment -t $99 -- ACTIVE_PROFILE pravaler"),
        "{log}"
    );
    assert!(
        log.contains("set-environment -t $99 -r -- STALE_GLOBAL"),
        "{log}"
    );
    assert!(log.contains("set-option -t $99 status off"), "{log}");
    assert!(
        log.contains("set-option -t $99 detach-on-destroy on"),
        "{log}"
    );
    let popup_line = log
        .lines()
        .find(|l| l.starts_with("display-popup "))
        .unwrap_or_else(|| panic!("expected display-popup attach in:\n{log}"));
    assert!(
        popup_line.contains("-T  infra (pravaler) · Esc Esc hide "),
        "{popup_line}"
    );
    assert!(
        log.contains("set-option -t =am-term-s4-p31: -u @am_term_esc_armed"),
        "expected armed double-Esc reset before attach:\n{log}"
    );
    assert!(
        popup_line.contains("-u TMUX")
            && popup_line.contains("-S /tmp/tmux-501/custom attach-session -t =am-term-s4-p31"),
        "{popup_line}"
    );

    // 2. Second press while scratch session already exists: reattaches directly without
    //    creating a duplicate session (preserving running jobs like `terraform apply`).
    let _ = fs::remove_file(&log_file);
    let out = binary()
        .args(["tmux-term", "-c", "/dev/ttys004", "%31"])
        .env("PATH", &bin_dir)
        .env("TMUX", "/tmp/tmux-501/custom,123,4")
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_PROJ", &proj_dir)
        .env("FAKE_SCRATCH_EXISTS", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        !log.contains("new-session "),
        "must reuse existing scratch session:\n{log}"
    );
    assert!(log.contains("attach-session -t =am-term-s4-p31"), "{log}");

    // 3. Pressing `prefix + t` from inside the scratch popup detaches cleanly without killing it.
    let _ = fs::remove_file(&log_file);
    let out = binary()
        .args(["tmux-term", "-c", "/dev/ttys009", "%99"])
        .env("PATH", &bin_dir)
        .env("TMUX", "/tmp/tmux-501/custom,123,99")
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_PROJ", &proj_dir)
        .env("FAKE_MODE", "inside_scratch")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        log.contains("set-option -t =am-term-s4-p31: -u @am_term_esc_armed"),
        "expected armed double-Esc reset when detaching:\n{log}"
    );
    assert!(
        log.contains("detach-client -t /dev/ttys009"),
        "expected detach-client from inside scratch session:\n{log}"
    );
    assert!(
        !log.contains("display-popup "),
        "must not nest another popup when detaching:\n{log}"
    );
}

#[test]
fn tmux_term_disarm_escape_clears_only_matching_sequence_silently() {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let log_file = dir.path().join("tmux.log");

    let fake_tmux = bin_dir.join("tmux");
    fs::write(
        &fake_tmux,
        r#"#!/bin/sh
echo "$*" >> "$FAKE_TMUX_LOG"
# Strip leading `-S <socket>` if present before matching the subcommand.
if [ "$1" = "-S" ]; then
  shift 2
fi
case "$1" in
  show-option)
    if [ "$FAKE_SESSION_GONE" = "1" ]; then
      exit 1
    fi
    printf '%s\n' "$FAKE_ARMED_SEQ"
    exit 0
    ;;
  set-option)
    exit 0
    ;;
esac
exit 0
"#,
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Matching sequence disarms `@am_term_esc_armed` on the exact scratch session & socket.
    let out = binary()
        .args([
            "tmux-term",
            "--disarm-escape",
            "am-term-s4-p31",
            "3",
            "--socket",
            "/tmp/tmux-501/custom",
            "--delay-ms",
            "0",
        ])
        .env("PATH", &bin_dir)
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_ARMED_SEQ", "3")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        log.contains(
            "-S /tmp/tmux-501/custom show-option -t =am-term-s4-p31: -qv @am_term_esc_armed"
        ),
        "{log}"
    );
    assert!(
        log.contains(
            "-S /tmp/tmux-501/custom set-option -t =am-term-s4-p31: -u @am_term_esc_armed"
        ),
        "{log}"
    );

    // 2. Stale timer (newer Esc already incremented seq to 4) must NOT disarm.
    let _ = fs::remove_file(&log_file);
    let out = binary()
        .args([
            "tmux-term",
            "--disarm-escape",
            "am-term-s4-p31",
            "3",
            "--delay-ms",
            "0",
        ])
        .env("PATH", &bin_dir)
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_ARMED_SEQ", "4")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        !log.contains("set-option "),
        "stale timer must not clear newer armed sequence:\n{log}"
    );

    // 3. Closed/missing scratch session exits 0 silently (never triggers a tmux error banner).
    let _ = fs::remove_file(&log_file);
    let out = binary()
        .args([
            "tmux-term",
            "--disarm-escape",
            "am-term-s4-p31",
            "3",
            "--delay-ms",
            "0",
        ])
        .env("PATH", &bin_dir)
        .env("FAKE_TMUX_LOG", &log_file)
        .env("FAKE_SESSION_GONE", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));

    // 4. Non-scratch session names are ignored without invoking tmux.
    let _ = fs::remove_file(&log_file);
    let out = binary()
        .args([
            "tmux-term",
            "--disarm-escape",
            "regular-session",
            "1",
            "--delay-ms",
            "0",
        ])
        .env("PATH", &bin_dir)
        .env("FAKE_TMUX_LOG", &log_file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        !log_file.exists(),
        "must not query or modify non-scratch tmux sessions"
    );
}
