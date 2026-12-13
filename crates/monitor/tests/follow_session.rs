//! Integration tests for read-only `--follow` session tracking (`FollowTracker`)
//! across Claude Code, Antigravity CLI, and OpenCode.

mod common;

use chrono::{DateTime, Utc};
use common::TempDir;
use monitor::discovery::{FollowTracker, SourceChoice, project_dir_name};
use monitor::translation::SourceKind;
use monitor_domain::SessionPlatform;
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

#[test]
fn end_to_end_waiting_follow_hot_swap_and_console_toggle_preserves_view() {
    use monitor::discovery::{Request, WaitFilter, try_resolve_waiting_with_root};
    use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
    use monitor::polling::POLL_INTERVAL;
    use monitor::tui::cpu_meter::Meter;
    use monitor::tui::event_loop::{
        Environment, Parameters, RuntimeOptions, WaitingInfo, run_waiting_with_follow,
    };
    use monitor::tui::keys::{Input as KeyInput, Key};
    use monitor::tui::layout::View;
    use monitor::tui::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::rc::Rc;
    use std::time::Duration;

    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let project = tmp.path().join("e2e-repo");
    fs::create_dir_all(&project).unwrap();
    let proj_dir = claude_root
        .join("projects")
        .join(project_dir_name(&project.to_string_lossy()));
    fs::create_dir_all(&proj_dir).unwrap();

    let base_utc = DateTime::<Utc>::from(SystemTime::now());
    let ts = base_utc.to_rfc3339();
    let write_idle_claude_session = |session_id: &str, title: &str, prompt: &str| {
        let path = proj_dir.join(format!("{session_id}.jsonl"));
        let content = format!(
            concat!(
                "{{\"type\":\"user\",\"sessionId\":\"{sid}\",\"cwd\":\"{cwd}\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"user\",\"content\":\"{prompt}\"}}}}\n",
                "{{\"type\":\"custom-title\",\"sessionId\":\"{sid}\",\"customTitle\":\"{title}\"}}\n",
                "{{\"type\":\"system\",\"subtype\":\"turn_duration\",\"sessionId\":\"{sid}\",\"timestamp\":\"{ts}\",\"durationMs\":42}}\n"
            ),
            sid = session_id,
            cwd = project.to_string_lossy(),
            ts = ts,
            prompt = prompt,
            title = title,
        );
        fs::write(&path, content).unwrap();
        path
    };

    // Pre-existing sibling session must never be attached.
    let sibling_id = "00000000-0000-4000-8000-000000000000";
    write_idle_claude_session(sibling_id, "Sibling Old", "sibling prompt");

    let sess_a = "aaaaaaaa-0000-4000-8000-000000000101";
    let sess_b = "bbbbbbbb-0000-4000-8000-000000000102";
    let sess_c = "cccccccc-0000-4000-8000-000000000103";

    let tracker = Rc::new(RefCell::new(FollowTracker::new(
        Some(claude_root.clone()),
        None,
        None,
        SourceChoice::Auto,
        project.clone(),
        &[],
        Some(sess_a),
        now_ms(),
    )));

    type Hook = Box<dyn FnMut()>;
    struct E2eEnv {
        now: Duration,
        base: DateTime<Utc>,
        events: VecDeque<(Duration, KeyInput)>,
        hooks: VecDeque<(Duration, Hook)>,
    }

    impl E2eEnv {
        fn run_due_hooks(&mut self) {
            while let Some((when, _)) = self.hooks.front() {
                if *when <= self.now {
                    let (_, mut hook) = self.hooks.pop_front().unwrap();
                    hook();
                } else {
                    break;
                }
            }
        }
    }

    impl Environment for E2eEnv {
        fn now(&self) -> Duration {
            self.now
        }

        fn now_utc(&self) -> DateTime<Utc> {
            self.base + self.now
        }

        fn wait(&mut self, limit: Duration) -> io::Result<Option<KeyInput>> {
            assert!(
                self.now < Duration::from_secs(60),
                "e2e scripted loop did not terminate"
            );
            let mut deadline = self.now + limit;
            if let Some((when, _)) = self.hooks.front() {
                if *when < deadline {
                    deadline = *when;
                }
            }
            match self.events.front() {
                Some((when, _)) if *when <= deadline => {
                    let (when, input) = self.events.pop_front().unwrap();
                    self.now = self.now.max(when);
                    self.run_due_hooks();
                    Ok(Some(input))
                }
                _ => {
                    self.now = deadline;
                    self.run_due_hooks();
                    Ok(None)
                }
            }
        }
    }

    fn push_console_cmd(events: &mut Vec<(Duration, KeyInput)>, start_ms: u64, cmd: &str) {
        let mut t = start_ms;
        events.push((Duration::from_millis(t), KeyInput::character('/')));
        for ch in cmd.chars() {
            t += 10;
            events.push((Duration::from_millis(t), KeyInput::character(ch)));
        }
        t += 10;
        events.push((
            Duration::from_millis(t),
            KeyInput::Key {
                key: Key::Enter,
                ctrl: false,
            },
        ));
    }

    let mut events: Vec<(Duration, KeyInput)> = Vec::new();
    // Toggle boxes-only view after session A attaches, before session B appears.
    events.push((Duration::from_millis(900), KeyInput::character('b')));
    // Disable follow before session C appears.
    push_console_cmd(&mut events, 2_800, "follow off");
    // Re-enable follow after session C has been sitting on disk for >2 seconds.
    push_console_cmd(&mut events, 5_500, "follow on");
    // Quit after session C hot-swaps and renders.
    events.push((Duration::from_millis(6_200), KeyInput::character('q')));

    let proj_dir_a = proj_dir.clone();
    let proj_a = project.clone();
    let ts_a = ts.clone();
    let proj_dir_b = proj_dir.clone();
    let proj_b = project.clone();
    let ts_b = ts.clone();
    let proj_dir_c = proj_dir.clone();
    let proj_c = project.clone();
    let ts_c = ts.clone();

    let transitions: Rc<RefCell<Vec<(&'static str, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let transitions_check = transitions.clone();

    let hooks: VecDeque<(Duration, Hook)> = VecDeque::from([
        (
            Duration::from_millis(300),
            Box::new(move || {
                let path = proj_dir_a.join(format!("{sess_a}.jsonl"));
                let content = format!(
                    concat!(
                        "{{\"type\":\"user\",\"sessionId\":\"{sid}\",\"cwd\":\"{cwd}\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"user\",\"content\":\"hello A\"}}}}\n",
                        "{{\"type\":\"custom-title\",\"sessionId\":\"{sid}\",\"customTitle\":\"Session Alpha\"}}\n",
                        "{{\"type\":\"system\",\"subtype\":\"turn_duration\",\"sessionId\":\"{sid}\",\"timestamp\":\"{ts}\",\"durationMs\":42}}\n"
                    ),
                    sid = sess_a,
                    cwd = proj_a.to_string_lossy(),
                    ts = ts_a,
                );
                fs::write(&path, content).unwrap();
            }) as Hook,
        ),
        (
            Duration::from_millis(1_200),
            Box::new(move || {
                let path = proj_dir_b.join(format!("{sess_b}.jsonl"));
                let content = format!(
                    concat!(
                        "{{\"type\":\"user\",\"sessionId\":\"{sid}\",\"cwd\":\"{cwd}\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"user\",\"content\":\"after clear B\"}}}}\n",
                        "{{\"type\":\"custom-title\",\"sessionId\":\"{sid}\",\"customTitle\":\"Session Beta\"}}\n",
                        "{{\"type\":\"system\",\"subtype\":\"turn_duration\",\"sessionId\":\"{sid}\",\"timestamp\":\"{ts}\",\"durationMs\":42}}\n"
                    ),
                    sid = sess_b,
                    cwd = proj_b.to_string_lossy(),
                    ts = ts_b,
                );
                fs::write(&path, content).unwrap();
            }) as Hook,
        ),
        (
            Duration::from_millis(3_100),
            Box::new(move || {
                let path = proj_dir_c.join(format!("{sess_c}.jsonl"));
                let content = format!(
                    concat!(
                        "{{\"type\":\"user\",\"sessionId\":\"{sid}\",\"cwd\":\"{cwd}\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"user\",\"content\":\"after clear C\"}}}}\n",
                        "{{\"type\":\"custom-title\",\"sessionId\":\"{sid}\",\"customTitle\":\"Session Gamma\"}}\n",
                        "{{\"type\":\"system\",\"subtype\":\"turn_duration\",\"sessionId\":\"{sid}\",\"timestamp\":\"{ts}\",\"durationMs\":42}}\n"
                    ),
                    sid = sess_c,
                    cwd = proj_c.to_string_lossy(),
                    ts = ts_c,
                );
                fs::write(&path, content).unwrap();
            }) as Hook,
        ),
        (
            Duration::from_millis(5_400),
            Box::new(move || {
                // Session C has existed since 3_100ms (>2x FOLLOW_POLL_INTERVAL),
                // yet `/follow off` must have kept us on session B.
                assert_eq!(
                    transitions_check.borrow().len(),
                    2,
                    "session C must be ignored while `/follow off` is active: {:?}",
                    transitions_check.borrow()
                );
            }) as Hook,
        ),
    ]);

    let mut env = E2eEnv {
        now: Duration::ZERO,
        base: base_utc,
        events: VecDeque::from(events),
        hooks,
    };

    let wait_transitions = transitions.clone();
    let follow_transitions = transitions.clone();
    let wait_tracker = tracker.clone();
    let follow_tracker = tracker.clone();
    let wait_root = claude_root.clone();
    let wait_req = Request {
        session: Some(sess_a.to_owned()),
        project: Some(project.clone()),
        current_dir: project.clone(),
        ..Request::default()
    };
    let wait_filter = WaitFilter::default();

    let wait_probe = move || -> io::Result<Option<(monitor::polling::Poller, Observer)>> {
        let Some(chosen) = try_resolve_waiting_with_root(
            &wait_root,
            SourceChoice::Claude,
            &wait_req,
            &wait_filter,
        )
        .map_err(|e| io::Error::other(e.to_string()))?
        else {
            return Ok(None);
        };
        let pair = Observer::start_for_session(
            &chosen,
            POLL_INTERVAL,
            STALENESS_INTERVAL,
            DEFAULT_LOG_CAP,
        )?;
        {
            let mut guard = wait_tracker.borrow_mut();
            guard.pin_source_from_kind(chosen.source);
            guard.record_attached(chosen.session.as_str(), now_ms());
        }
        wait_transitions
            .borrow_mut()
            .push(("wait", chosen.session.as_str().to_owned()));
        Ok(Some(pair))
    };

    let follow_probe =
        move |current_is_idle: bool| -> io::Result<Option<(monitor::polling::Poller, Observer)>> {
            if !current_is_idle {
                return Ok(None);
            }
            let chosen = {
                let mut guard = follow_tracker.borrow_mut();
                match guard.poll_next() {
                    Ok(Some(chosen)) => chosen,
                    Ok(None) => return Ok(None),
                    Err(msg) => return Err(io::Error::other(msg)),
                }
            };
            let pair = Observer::start_for_session(
                &chosen,
                POLL_INTERVAL,
                STALENESS_INTERVAL,
                DEFAULT_LOG_CAP,
            )?;
            follow_transitions
                .borrow_mut()
                .push(("follow", chosen.session.as_str().to_owned()));
            Ok(Some(pair))
        };

    let mut terminal = Terminal::new(TestBackend::new(120, 14)).expect("terminal");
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

    let outcome = run_waiting_with_follow::<_, _, _, io::Sink, _, _>(
        &mut terminal,
        &mut env,
        WaitingInfo::new(
            "claude",
            Some(SessionPlatform::ClaudeCode),
            "waiting for claude session...",
        ),
        wait_probe,
        &mut meter,
        &params,
        &RuntimeOptions::default(),
        None,
        true,
        follow_probe,
    )
    .expect("run_waiting_with_follow");

    assert_eq!(outcome.code, 0);
    assert_eq!(
        tracker.borrow().source(),
        SourceChoice::Claude,
        "Auto tracker should pin to Claude upon wait attach"
    );
    assert_eq!(
        *transitions.borrow(),
        vec![
            ("wait", sess_a.to_owned()),
            ("follow", sess_b.to_owned()),
            ("follow", sess_c.to_owned()),
        ],
        "expected waiting -> A -> B (/clear) -> C (after /follow on) without sibling"
    );

    let buf = terminal.backend().buffer();
    let w = buf.area.width as usize;
    let screen = buf
        .content()
        .chunks(w.max(1))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen.contains("Session Gamma"),
        "top border should display session C title:\n{screen}"
    );
    assert!(
        !screen.contains("waiting for claude session...")
            && !screen.contains("Session Alpha")
            && !screen.contains("Session Beta"),
        "older session titles and waiting text should be gone:\n{screen}"
    );
    assert!(
        !screen.contains('┈'),
        "boxes_only view toggled via `b` must be preserved across hot-swaps:\n{screen}"
    );
    assert!(
        screen.contains('╭') && screen.contains('╯'),
        "border frame must stay intact across hot-swaps:\n{screen}"
    );
}
