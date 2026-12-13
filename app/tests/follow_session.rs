//! Integration tests for read-only `--follow` session tracking (`FollowTracker`)
//! across Claude Code, Antigravity CLI, and OpenCode.

mod common;

use app::discovery::{FollowTracker, SourceChoice, project_dir_name};
use app::translation::SourceKind;
use chrono::{DateTime, Utc};
use common::TempDir;
use domain::SessionPlatform;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn append_line(path: &Path, line: &str) {
    let mut f = OpenOptions::new().append(true).open(path).unwrap();
    writeln!(f, "{line}").unwrap();
}

fn run_sqlite(db_path: &Path, sql: &str) {
    let status = Command::new("sqlite3")
        .arg(db_path)
        .arg(sql)
        .status()
        .expect("run sqlite3");
    assert!(status.success(), "sqlite3 failed for SQL:\n{sql}");
}

#[test]
fn follow_claude_ignores_siblings_handles_over_64_and_tracks_repeated_clears() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let project = tmp.path().join("my-repo");
    fs::create_dir_all(&project).unwrap();
    let proj_dir = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&proj_dir).unwrap();

    // Seed 70 pre-existing sibling sessions (exceeding the 64-item CLI exclude cap)
    // plus the currently attached session A.
    let mut sibling_paths = Vec::new();
    for i in 0..70 {
        let p = proj_dir.join(format!("sibling-{i:03}.jsonl"));
        fs::write(
            &p,
            "{\"type\":\"user\",\"message\":{\"content\":\"old\"}}\n",
        )
        .unwrap();
        sibling_paths.push(p);
    }
    let session_a = "aaaaaaaa-0000-4000-8000-000000000001";
    let path_a = proj_dir.join(format!("{session_a}.jsonl"));
    fs::write(
        &path_a,
        "{\"type\":\"user\",\"message\":{\"content\":\"initial\"}}\n",
    )
    .unwrap();

    let mut tracker = FollowTracker::new(
        Some(claude_root.clone()),
        None,
        None,
        SourceChoice::Claude,
        project.clone(),
        &[],
        Some(session_a),
        now_ms(),
    );
    assert!(
        tracker.seen_sessions().len() >= 71,
        "expected all 70 siblings + session A in unbounded seen_sessions"
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Updating pre-existing sibling sessions (including the 70th) and session A
    // must NEVER trigger a switch.
    append_line(&sibling_paths[0], "{\"type\":\"assistant\"}");
    append_line(&sibling_paths[69], "{\"type\":\"assistant\"}");
    append_line(&path_a, "{\"type\":\"assistant\"}");
    assert_eq!(tracker.poll_next().unwrap(), None);

    // First `/clear` -> brand-new session B with a single initial line.
    let session_b = "bbbbbbbb-0000-4000-8000-000000000002";
    let path_b = proj_dir.join(format!("{session_b}.jsonl"));
    fs::write(
        &path_b,
        "{\"type\":\"user\",\"message\":{\"content\":\"after first clear\"}}\n",
    )
    .unwrap();

    let found_b = tracker
        .poll_next()
        .unwrap()
        .expect("should detect session B after /clear");
    assert_eq!(found_b.session.as_str(), session_b);
    assert_eq!(found_b.source, SourceKind::Claude);
    assert_eq!(found_b.path, path_b);

    // Subsequent polls without another new session return None even if A or B get new writes.
    append_line(&path_a, "{\"type\":\"user\"}");
    append_line(&path_b, "{\"type\":\"assistant\"}");
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Second `/clear` -> brand-new session C.
    let session_c = "cccccccc-0000-4000-8000-000000000003";
    let path_c = proj_dir.join(format!("{session_c}.jsonl"));
    fs::write(
        &path_c,
        "{\"type\":\"user\",\"message\":{\"content\":\"after second clear\"}}\n",
    )
    .unwrap();

    let found_c = tracker
        .poll_next()
        .unwrap()
        .expect("should detect session C after second /clear");
    assert_eq!(found_c.session.as_str(), session_c);

    // Never bounces back to A, B, or C.
    append_line(&path_a, "{\"type\":\"assistant\"}");
    append_line(&path_b, "{\"type\":\"assistant\"}");
    append_line(&path_c, "{\"type\":\"assistant\"}");
    assert_eq!(tracker.poll_next().unwrap(), None);
}

#[test]
fn follow_antigravity_handles_with_and_without_conversation_id_and_repeated_new() {
    let tmp = TempDir::new();
    let agy_root = tmp.path().join("agy");
    let project = tmp.path().join("my-repo");
    let other_project = tmp.path().join("other-repo");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other_project).unwrap();
    let ws = project.to_string_lossy().into_owned();
    let other_ws = other_project.to_string_lossy().into_owned();

    let write_agy_transcript = |conv_id: &str, created_at: &str, content: &str| {
        let logs = agy_root
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join("transcript.jsonl");
        fs::write(
            &path,
            format!(
                "{{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"{created_at}\",\"content\":\"{content}\"}}\n"
            ),
        )
        .unwrap();
        path
    };

    let t0 = now_ms();
    let t0_rfc = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let sibling_id = "11111111-0000-4000-8000-000000000001";
    let conv_a = "aaaaaaaa-0000-4000-8000-000000000001";
    let sibling_path = write_agy_transcript(sibling_id, &t0_rfc, "sibling prompt");
    let path_a = write_agy_transcript(conv_a, &t0_rfc, "session A prompt");

    let hist_path = agy_root.join("history.jsonl");
    fs::write(
        &hist_path,
        format!(
            concat!(
                "{{\"display\":\"sibling prompt\",\"timestamp\":{t0},\"workspace\":\"{ws}\",\"conversationId\":\"{sibling_id}\"}}\n",
                "{{\"display\":\"session A prompt\",\"timestamp\":{t0},\"workspace\":\"{ws}\",\"conversationId\":\"{conv_a}\"}}\n"
            ),
            t0 = t0,
            ws = ws,
            sibling_id = sibling_id,
            conv_a = conv_a,
        ),
    )
    .unwrap();

    let mut tracker = FollowTracker::new(
        None,
        Some(agy_root.clone()),
        None,
        SourceChoice::Antigravity,
        project.clone(),
        &[],
        Some(conv_a),
        t0,
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Updating sibling or A must never jump, and a conversation in another workspace is ignored.
    append_line(&sibling_path, "{\"step_index\":1,\"type\":\"GENERIC\"}");
    append_line(&path_a, "{\"step_index\":1,\"type\":\"GENERIC\"}");
    let other_conv = "99999999-0000-4000-8000-000000000099";
    let now_rfc = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let t_other = now_ms();
    write_agy_transcript(other_conv, &now_rfc, "other workspace");
    append_line(
        &hist_path,
        &format!(
            "{{\"display\":\"other workspace\",\"timestamp\":{t_other},\"workspace\":\"{other_ws}\",\"conversationId\":\"{other_conv}\"}}"
        ),
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // First `/new` -> brand-new 1-turn conversation B whose history.jsonl line omits `conversationId`.
    let conv_b = "bbbbbbbb-0000-4000-8000-000000000002";
    let b_rfc = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let t_b = now_ms();
    let path_b = write_agy_transcript(conv_b, &b_rfc, "hello brand new conv B");
    append_line(
        &hist_path,
        &format!(
            "{{\"display\":\"hello brand new conv B\",\"timestamp\":{t_b},\"workspace\":\"{ws}\"}}"
        ),
    );

    let found_b = tracker
        .poll_next()
        .unwrap()
        .expect("should detect brand-new 1-turn Antigravity conversation B");
    assert_eq!(found_b.session.as_str(), conv_b);
    assert_eq!(found_b.source, SourceKind::Antigravity);
    assert_eq!(found_b.path, path_b);
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Second `/new` -> brand-new conversation C with explicit `conversationId`.
    let conv_c = "cccccccc-0000-4000-8000-000000000003";
    let c_rfc = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let t_c = now_ms();
    let path_c = write_agy_transcript(conv_c, &c_rfc, "hello conv C");
    append_line(
        &hist_path,
        &format!(
            "{{\"display\":\"hello conv C\",\"timestamp\":{t_c},\"workspace\":\"{ws}\",\"conversationId\":\"{conv_c}\"}}"
        ),
    );

    let found_c = tracker
        .poll_next()
        .unwrap()
        .expect("should detect Antigravity conversation C");
    assert_eq!(found_c.session.as_str(), conv_c);
    assert_eq!(found_c.path, path_c);

    // Never bounces back to sibling, A, or B even when their transcripts get appended.
    append_line(&sibling_path, "{\"step_index\":2,\"type\":\"GENERIC\"}");
    append_line(&path_a, "{\"step_index\":2,\"type\":\"GENERIC\"}");
    append_line(&path_b, "{\"step_index\":2,\"type\":\"GENERIC\"}");
    assert_eq!(tracker.poll_next().unwrap(), None);
}

#[test]
fn follow_opencode_ignores_siblings_and_subagents_and_tracks_repeated_new() {
    let tmp = TempDir::new();
    let oc_root = tmp.path().join("opencode");
    let project = tmp.path().join("my-repo");
    let other_project = tmp.path().join("other-repo");
    fs::create_dir_all(&oc_root).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other_project).unwrap();
    let ws = project.to_string_lossy().into_owned();
    let other_ws = other_project.to_string_lossy().into_owned();
    let db_path = oc_root.join("opencode.db");

    let t0 = now_ms() as i64;
    run_sqlite(
        &db_path,
        &format!(
            "CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER); \
             INSERT INTO session VALUES ('ses_sibling', 'p1', NULL, 's0', '{ws}', 'Sibling', '1.0', {old}, {old}); \
             INSERT INTO session VALUES ('ses_a', 'p1', NULL, 's1', '{ws}', 'Session A', '1.0', {t0}, {t0});",
            old = t0 - 10_000,
        ),
    );

    let mut tracker = FollowTracker::new(
        None,
        None,
        Some(oc_root.clone()),
        SourceChoice::OpenCode,
        project.clone(),
        &[],
        Some("ses_a"),
        t0 as u64,
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Updating sibling/A, inserting a subagent child (parent_id IS NOT NULL), or
    // inserting a session in another workspace must never trigger a switch.
    let t1 = now_ms() as i64 + 100;
    run_sqlite(
        &db_path,
        &format!(
            "UPDATE session SET time_updated = {t1} WHERE id IN ('ses_sibling', 'ses_a'); \
             INSERT INTO session VALUES ('ses_child', 'p1', 'ses_a', 'sub', '{ws}', 'Subagent', '1.0', {t1}, {t1}); \
             INSERT INTO session VALUES ('ses_other', 'p2', NULL, 'o1', '{other_ws}', 'Other', '1.0', {t1}, {t1});"
        ),
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // First `/new` -> brand-new root session B.
    let t2 = now_ms() as i64 + 200;
    run_sqlite(
        &db_path,
        &format!(
            "INSERT INTO session VALUES ('ses_b', 'p1', NULL, 's2', '{ws}', 'Session B', '1.0', {t2}, {t2});"
        ),
    );
    let found_b = tracker
        .poll_next()
        .unwrap()
        .expect("should detect OpenCode session B");
    assert_eq!(found_b.session.as_str(), "ses_b");
    assert_eq!(found_b.source, SourceKind::OpenCode);
    assert_eq!(tracker.poll_next().unwrap(), None);

    // Second `/new` -> brand-new root session C.
    let t3 = now_ms() as i64 + 300;
    run_sqlite(
        &db_path,
        &format!(
            "INSERT INTO session VALUES ('ses_c', 'p1', NULL, 's3', '{ws}', 'Session C', '1.0', {t3}, {t3});"
        ),
    );
    let found_c = tracker
        .poll_next()
        .unwrap()
        .expect("should detect OpenCode session C");
    assert_eq!(found_c.session.as_str(), "ses_c");

    // Touching A/B/sibling never bounces back.
    let t4 = now_ms() as i64 + 400;
    run_sqlite(
        &db_path,
        &format!(
            "UPDATE session SET time_updated = {t4} WHERE id IN ('ses_sibling', 'ses_a', 'ses_b');"
        ),
    );
    assert_eq!(tracker.poll_next().unwrap(), None);
}

#[test]
fn follow_auto_source_pins_to_attached_platform_and_supports_record_attached_and_unsee() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let oc_root = tmp.path().join("opencode");
    let project = tmp.path().join("shared-repo");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&oc_root).unwrap();

    let claude_proj = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&claude_proj).unwrap();

    let ws = project.to_string_lossy().into_owned();
    let db_path = oc_root.join("opencode.db");
    let t0 = now_ms();
    run_sqlite(
        &db_path,
        "CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER);",
    );

    // Tracker starts in SourceChoice::Auto (e.g., waiting mode before initial attach).
    let mut tracker = FollowTracker::new(
        Some(claude_root),
        None,
        Some(oc_root),
        SourceChoice::Auto,
        project,
        &[],
        None,
        t0,
    );
    assert_eq!(tracker.source(), SourceChoice::Auto);

    // Initial Claude session attaches -> pin to Claude and record attached.
    let sess_a = "aaaaaaaa-0000-4000-8000-000000000010";
    fs::write(claude_proj.join(format!("{sess_a}.jsonl")), "{}\n").unwrap();
    tracker.pin_source_from_platform(SessionPlatform::ClaudeCode);
    tracker.record_attached(sess_a, now_ms());
    assert_eq!(tracker.source(), SourceChoice::Claude);

    // A brand-new OpenCode session in the SAME directory must be ignored because
    // we pinned to Claude!
    let t_oc = now_ms() as i64 + 100;
    run_sqlite(
        &db_path,
        &format!(
            "INSERT INTO session VALUES ('ses_unrelated', 'p1', NULL, 'u1', '{ws}', 'Unrelated OC', '1.0', {t_oc}, {t_oc});"
        ),
    );
    assert_eq!(tracker.poll_next().unwrap(), None);

    // A brand-new Claude session IS detected.
    let sess_b = "bbbbbbbb-0000-4000-8000-000000000020";
    fs::write(claude_proj.join(format!("{sess_b}.jsonl")), "{}\n").unwrap();
    let found = tracker
        .poll_next()
        .unwrap()
        .expect("should detect new Claude session");
    assert_eq!(found.session.as_str(), sess_b);

    // If opening the session failed transiently and caller calls `unsee`, next poll retries it.
    tracker.unsee(sess_b);
    let retried = tracker
        .poll_next()
        .unwrap()
        .expect("should retry unseen session");
    assert_eq!(retried.session.as_str(), sess_b);
    assert_eq!(tracker.poll_next().unwrap(), None);
}
