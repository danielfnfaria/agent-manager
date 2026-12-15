//! End-to-end binary tests for `--auto` mode against the compiled `agent-manager` executable.

mod common;

use common::*;
use monitor::discovery::{antigravity_transcript_path, project_dir_name};
use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

fn binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-manager"));
    cmd.env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME");
    cmd
}

fn set_mtime(path: &Path, time: SystemTime) {
    let f = File::options().write(true).open(path).expect("open mtime");
    f.set_times(FileTimes::new().set_modified(time))
        .expect("set mtime");
}

fn write_claude_session(
    claude_root: &Path,
    project_path: &Path,
    session_id: &str,
    input_tokens: u64,
    open_turn: bool,
    mtime: SystemTime,
) -> PathBuf {
    let project_str = project_path.to_string_lossy();
    let dir = claude_root
        .join("projects")
        .join(project_dir_name(&project_str));
    fs::create_dir_all(&dir).expect("create claude project dir");
    let path = dir.join(format!("{session_id}.jsonl"));
    let mut lines = vec![
        format!(
            r#"{{"type":"user","sessionId":"{session_id}","timestamp":"2026-11-30T10:00:00Z","cwd":"{project_str}","message":{{"role":"user","content":"work"}}}}"#
        ),
        format!(
            r#"{{"type":"assistant","sessionId":"{session_id}","timestamp":"2026-11-30T10:00:05Z","cwd":"{project_str}","message":{{"id":"msg-1","model":"claude-opus","usage":{{"input_tokens":{input_tokens},"output_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"content":[{{"type":"text","text":"working"}}]}}}}"#
        ),
    ];
    if !open_turn {
        lines.push(format!(
            r#"{{"type":"system","subtype":"turn_duration","sessionId":"{session_id}","timestamp":"2026-11-30T10:00:10Z","durationMs":10000}}"#
        ));
    }
    fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write claude session");
    set_mtime(&path, mtime);
    path
}

fn write_agy_session(
    agy_root: &Path,
    project_path: &Path,
    conv_id: &str,
    input_tokens: u64,
    open_turn: bool,
    mtime: SystemTime,
) -> PathBuf {
    let project_str = project_path.to_string_lossy();
    fs::create_dir_all(agy_root).expect("create agy root");
    let history = agy_root.join("history.jsonl");
    if !history.exists() {
        fs::write(&history, "").expect("create history");
    }
    append(
        &history,
        &format!(
            r#"{{"display":"Start","timestamp":1796028793281,"workspace":"{project_str}","conversationId":"{conv_id}"}}"#
        ),
    );
    append(&history, "\n");

    let transcript = antigravity_transcript_path(agy_root, conv_id);
    fs::create_dir_all(transcript.parent().expect("logs parent")).expect("create agy logs");
    let mut lines = vec![
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-30T10:00:00Z","content":"<USER_REQUEST>\nStart\n</USER_REQUEST>"}"#.to_owned(),
        format!(
            r#"{{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T10:00:01Z","model":"gemini-4-neon-high","input_tokens":{input_tokens},"output_tokens":20,"tool_calls":[{{"name":"read_file","args":{{"Path":"\"README.md\""}}}}]}}"#
        ),
    ];
    if !open_turn {
        lines.push(
            r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T10:00:05Z","model":"gemini-4-neon-high","content":"Done."}"#.to_owned(),
        );
    }
    fs::write(&transcript, format!("{}\n", lines.join("\n"))).expect("write agy transcript");
    set_mtime(&transcript, mtime);
    transcript
}

#[test]
fn auto_headless_prefers_active_session_across_sources_in_both_directions() {
    let now = SystemTime::now();

    // Case 1: active Antigravity (45s ago, input=1111) beats newer idle Claude (2s ago, input=2222).
    {
        let tmp = TempDir::new();
        let home = tmp.path().join("home");
        let project = home.join("work/repo-a");
        fs::create_dir_all(&project).expect("create project");
        let claude_root = home.join(".claude");
        let agy_root = home.join(".gemini/antigravity-cli");

        write_claude_session(
            &claude_root,
            &project,
            "claude-idle",
            2222,
            false,
            now - Duration::from_secs(2),
        );
        write_agy_session(
            &agy_root,
            &project,
            "11111111-1111-4111-8111-111111111111",
            1111,
            true,
            now - Duration::from_secs(45),
        );

        let output = binary()
            .args([
                "--auto",
                "--headless",
                "--duration",
                "0.1",
                "--interval",
                "50",
            ])
            .current_dir(&project)
            .env("HOME", &home)
            .stdin(Stdio::null())
            .output()
            .expect("run binary");
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("session busy | tokens input=1111 "),
            "expected active Antigravity session (input=1111), got:\n{stdout}"
        );
    }

    // Case 2: active Claude (45s ago, input=3333) beats newer idle Antigravity (2s ago, input=4444).
    {
        let tmp = TempDir::new();
        let home = tmp.path().join("home");
        let project = home.join("work/repo-b");
        fs::create_dir_all(&project).expect("create project");
        let claude_root = home.join(".claude");
        let agy_root = home.join(".gemini/antigravity-cli");

        write_claude_session(
            &claude_root,
            &project,
            "claude-active",
            3333,
            true,
            now - Duration::from_secs(45),
        );
        write_agy_session(
            &agy_root,
            &project,
            "22222222-2222-4222-8222-222222222222",
            4444,
            false,
            now - Duration::from_secs(2),
        );

        let output = binary()
            .args([
                "--auto",
                "--headless",
                "--duration",
                "0.1",
                "--interval",
                "50",
            ])
            .current_dir(&project)
            .env("HOME", &home)
            .stdin(Stdio::null())
            .output()
            .expect("run binary");
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("session busy | tokens input=3333 "),
            "expected active Claude session (input=3333), got:\n{stdout}"
        );
    }
}

#[test]
fn auto_headless_from_subdirectory_walks_to_git_repo_root_session() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let repo_root = home.join("projects/my-repo");
    let subdir = repo_root.join("crates/core/src");
    fs::create_dir_all(repo_root.join(".git")).expect("create .git");
    fs::create_dir_all(&subdir).expect("create subdir");

    let claude_root = home.join(".claude");
    let now = SystemTime::now();
    write_claude_session(
        &claude_root,
        &repo_root,
        "repo-root-session",
        5555,
        true,
        now - Duration::from_secs(10),
    );

    let output = binary()
        .args([
            "--auto",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .current_dir(&subdir)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .expect("run binary from subdir");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("tokens input=5555 "),
        "expected repo root session (input=5555), got:\n{stdout}"
    );
}

#[test]
fn auto_headless_source_flag_narrows_detection() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let project = home.join("work/source-narrow");
    fs::create_dir_all(&project).expect("create project");
    let claude_root = home.join(".claude");
    let agy_root = home.join(".gemini/antigravity-cli");
    let now = SystemTime::now();

    // Antigravity is active (input=6666), Claude is idle (input=7777).
    write_agy_session(
        &agy_root,
        &project,
        "33333333-3333-4333-8333-333333333333",
        6666,
        true,
        now - Duration::from_secs(20),
    );
    write_claude_session(
        &claude_root,
        &project,
        "claude-idle",
        7777,
        false,
        now - Duration::from_secs(5),
    );

    let claude_only = binary()
        .args([
            "--auto",
            "--source",
            "claude",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .current_dir(&project)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .expect("run claude only");
    assert_eq!(claude_only.status.code(), Some(0));
    let claude_out = String::from_utf8_lossy(&claude_only.stdout);
    assert!(
        claude_out.contains("tokens input=7777 "),
        "expected Claude session when --source claude:\n{claude_out}"
    );

    let agy_only = binary()
        .args([
            "--auto",
            "--source",
            "antigravity",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .current_dir(&project)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .expect("run agy only");
    assert_eq!(agy_only.status.code(), Some(0));
    let agy_out = String::from_utf8_lossy(&agy_only.stdout);
    assert!(
        agy_out.contains("tokens input=6666 "),
        "expected Antigravity session when --source antigravity:\n{agy_out}"
    );
}

#[test]
fn auto_headless_supports_project_and_root_flags_including_without_home() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let unrelated_cwd = tmp.path().join("unrelated");
    let target_project = home.join("work/explicit-project");
    fs::create_dir_all(&unrelated_cwd).expect("create cwd");
    fs::create_dir_all(&target_project).expect("create target project");

    let claude_root = home.join(".claude");
    let custom_root = tmp.path().join("custom-agy-root");
    let now = SystemTime::now();

    write_claude_session(
        &claude_root,
        &target_project,
        "claude-proj",
        8888,
        true,
        now - Duration::from_secs(10),
    );
    write_agy_session(
        &custom_root,
        &target_project,
        "44444444-4444-4444-8444-444444444444",
        9999,
        true,
        now - Duration::from_secs(5),
    );

    // --auto --project DIR resolves relative to DIR instead of CWD.
    let proj_out = binary()
        .args(["--auto", "--project"])
        .arg(&target_project)
        .args(["--headless", "--duration", "0.1", "--interval", "50"])
        .current_dir(&unrelated_cwd)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .expect("run --auto --project");
    assert_eq!(
        proj_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&proj_out.stderr)
    );
    let proj_stdout = String::from_utf8_lossy(&proj_out.stdout);
    assert!(
        proj_stdout.contains("tokens input=8888 "),
        "expected --project session (input=8888), got:\n{proj_stdout}"
    );

    // --auto --root DIR works even when HOME is unset.
    let root_out = binary()
        .args(["--auto", "--root"])
        .arg(&custom_root)
        .args(["--project"])
        .arg(&target_project)
        .args(["--headless", "--duration", "0.1", "--interval", "50"])
        .current_dir(&unrelated_cwd)
        .env_remove("HOME")
        .stdin(Stdio::null())
        .output()
        .expect("run --auto --root without HOME");
    assert_eq!(
        root_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&root_out.stderr)
    );
    let root_stdout = String::from_utf8_lossy(&root_out.stdout);
    assert!(
        root_stdout.contains("tokens input=9999 "),
        "expected --root session (input=9999), got:\n{root_stdout}"
    );
}

#[test]
fn auto_combined_with_explicit_target_exits_with_code_two() {
    let tmp = TempDir::new();
    let transcript = tmp.path().join("dummy.jsonl");
    fs::write(&transcript, "").expect("write dummy");

    for args in [
        vec!["--auto", "--file", transcript.to_str().unwrap()],
        vec!["--auto", "--session", "abc"],
        vec!["--auto", transcript.to_str().unwrap()],
        vec!["--session", "abc", "--auto"],
    ] {
        let output = binary()
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .expect("run invalid combo");
        assert_eq!(output.status.code(), Some(2), "args={args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("usage: agent-manager"), "{stderr}");
    }
}

#[test]
fn auto_without_matching_sessions_exits_with_code_one_and_reports_searched_paths() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let empty_dir = home.join("work/no-sessions");
    fs::create_dir_all(&empty_dir).expect("create empty dir");
    let claude_projects = home.join(".claude/projects");
    let agy_brain = home.join(".gemini/antigravity-cli/brain");
    fs::create_dir_all(&claude_projects).expect("create claude projects");
    fs::create_dir_all(&agy_brain).expect("create agy brain");

    let output = binary()
        .args(["--auto", "--headless", "--duration", "0.1"])
        .current_dir(&empty_dir)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .expect("run auto no sessions");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no session to observe (searched in"),
        "expected no-session error, got:\n{stderr}"
    );
    assert!(
        stderr.contains(".claude") && stderr.contains("antigravity-cli"),
        "expected searched paths in stderr, got:\n{stderr}"
    );
}

#[test]
fn claude_config_dir_overrides_home_dot_claude_across_discovery_modes() {
    let tmp = TempDir::new();
    let home = tmp.path().join("home");
    let project = home.join("work/pravaler");
    fs::create_dir_all(&project).expect("create project");

    let default_claude = home.join(".claude");
    let profile_claude = home.join(".claude-pravaler");
    let now = SystemTime::now();

    write_claude_session(
        &default_claude,
        &project,
        "11111111-1111-4111-8111-111111111111",
        1111,
        false,
        now,
    );
    write_claude_session(
        &profile_claude,
        &project,
        "22222222-2222-4222-8222-222222222222",
        4321,
        true,
        now,
    );

    // 1. `--auto` with CLAUDE_CONFIG_DIR selects the profile session, ignoring `$HOME/.claude`.
    let auto_out = binary()
        .args([
            "--auto",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .current_dir(&project)
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &profile_claude)
        .stdin(Stdio::null())
        .output()
        .expect("run --auto with CLAUDE_CONFIG_DIR");
    assert_eq!(
        auto_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    let auto_stdout = String::from_utf8_lossy(&auto_out.stdout);
    assert!(
        auto_stdout.contains("tokens input=4321 "),
        "expected profile session (input=4321), got:\n{auto_stdout}"
    );

    // 2. Explicit `--source claude --session <id>` resolves inside CLAUDE_CONFIG_DIR.
    let session_out = binary()
        .args([
            "--source",
            "claude",
            "--session",
            "22222222-2222-4222-8222-222222222222",
            "--headless",
            "--duration",
            "0.1",
            "--interval",
            "50",
        ])
        .current_dir(&project)
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &profile_claude)
        .stdin(Stdio::null())
        .output()
        .expect("run --session with CLAUDE_CONFIG_DIR");
    assert_eq!(
        session_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&session_out.stderr)
    );
    let session_stdout = String::from_utf8_lossy(&session_out.stdout);
    assert!(
        session_stdout.contains("tokens input=4321 "),
        "expected profile session (input=4321), got:\n{session_stdout}"
    );

    // 3. `tmux-status` honors CLAUDE_CONFIG_DIR too.
    let status_out = binary()
        .args([
            "tmux-status",
            "--source",
            "claude",
            "--color",
            "none",
            "--no-memory",
            "--project",
        ])
        .arg(&project)
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &profile_claude)
        .stdin(Stdio::null())
        .output()
        .expect("run tmux-status with CLAUDE_CONFIG_DIR");
    assert_eq!(
        status_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(
        status_stdout.contains("claude ◉") && status_stdout.contains("4.3k tok"),
        "expected busy profile claude session in tmux-status, got: {status_stdout:?}"
    );
}
