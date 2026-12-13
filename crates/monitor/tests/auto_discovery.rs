//! Integration tests for the `--auto` discovery engine (`monitor::auto_discovery`).
//! Uses temporary fixture trees only; never touches real `$HOME`.

mod common;

use common::*;
use monitor::auto_discovery::{detect_multi, detect_with_root, list_candidates_multi};
use monitor::discovery::{
    DiscoveryError, Precedence, SourceChoice, antigravity_transcript_path, project_dir_name,
};
use monitor::translation::SourceKind;
use std::collections::BTreeMap;
use std::fs::{self, File, FileTimes};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const STALENESS: Duration = Duration::from_secs(300);

fn set_mtime(path: &Path, time: SystemTime) {
    let f = File::options().write(true).open(path).expect("open mtime");
    f.set_times(FileTimes::new().set_modified(time))
        .expect("set mtime");
}

fn write_claude_session(
    claude_root: &Path,
    project_path: &str,
    session_id: &str,
    cwd_in_file: Option<&str>,
    open_turn: bool,
    mtime: SystemTime,
) -> PathBuf {
    let dir = claude_root
        .join("projects")
        .join(project_dir_name(project_path));
    fs::create_dir_all(&dir).expect("create project dir");
    let path = dir.join(format!("{session_id}.jsonl"));
    let cwd_field = cwd_in_file
        .map(|c| format!(r#","cwd":"{c}""#))
        .unwrap_or_default();
    let mut lines = vec![
        format!(
            r#"{{"type":"user","sessionId":"{session_id}","timestamp":"2026-11-30T10:00:00Z"{cwd_field},"message":{{"role":"user","content":"work on task"}}}}"#
        ),
        format!(
            r#"{{"type":"assistant","sessionId":"{session_id}","timestamp":"2026-11-30T10:00:05Z"{cwd_field},"message":{{"id":"msg-1","model":"claude-opus","content":[{{"type":"text","text":"working"}}]}}}}"#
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

fn write_claude_subagent(
    main_transcript: &Path,
    agent_id: &str,
    meta_json: Option<&str>,
    transcript_mtime: SystemTime,
    meta_mtime: Option<SystemTime>,
) -> PathBuf {
    let sub_dir = main_transcript.with_extension("").join("subagents");
    fs::create_dir_all(&sub_dir).expect("create subagents dir");
    let transcript = sub_dir.join(format!("agent-{agent_id}.jsonl"));
    fs::write(
        &transcript,
        r#"{"type":"user","sessionId":"sub","timestamp":"2026-11-30T10:01:00Z","message":{"role":"user","content":"subagent step"}}"#,
    )
    .expect("write subagent transcript");
    set_mtime(&transcript, transcript_mtime);

    if let Some(meta) = meta_json {
        let meta_path = sub_dir.join(format!("agent-{agent_id}.meta.json"));
        fs::write(&meta_path, meta).expect("write subagent meta");
        set_mtime(&meta_path, meta_mtime.unwrap_or(transcript_mtime));
    }
    transcript
}

fn append_agy_history(agy_root: &Path, line: &str) {
    fs::create_dir_all(agy_root).expect("create agy root");
    let history = agy_root.join("history.jsonl");
    if !history.exists() {
        fs::write(&history, "").expect("create history");
    }
    append(&history, &format!("{line}\n"));
}

fn write_agy_session(
    agy_root: &Path,
    workspace: &str,
    conv_id: &str,
    open_turn: bool,
    child_ids: &[&str],
    mtime: SystemTime,
) -> PathBuf {
    append_agy_history(
        agy_root,
        &format!(
            r#"{{"display":"Start task","timestamp":1796028793281,"workspace":"{workspace}","conversationId":"{conv_id}"}}"#
        ),
    );
    let transcript = antigravity_transcript_path(agy_root, conv_id);
    fs::create_dir_all(transcript.parent().expect("logs parent")).expect("create agy logs dir");
    let mut lines = vec![
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-30T10:00:00Z","content":"<USER_REQUEST>\nStart task\n</USER_REQUEST>"}"#.to_owned(),
    ];
    let mut step = 1u64;
    for child in child_ids {
        lines.push(format!(
            r#"{{"step_index":{step},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T10:00:01Z","model":"gemini-4-neon-high","tool_calls":[{{"name":"invoke_subagent","args":{{"TypeName":"\"research\"","Role":"\"Worker\""}}}}]}}"#
        ));
        step += 1;
        lines.push(format!(
            r#"{{"step_index":{step},"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-11-30T10:00:02Z","content":"Created the following subagent:\n{{\n  \"conversationId\": \"{child}\"\n}}"}}"#
        ));
        step += 1;
    }
    if !open_turn {
        lines.push(format!(
            r#"{{"step_index":{step},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T10:00:10Z","model":"gemini-4-neon-high","content":"Finished."}}"#
        ));
    }
    fs::write(&transcript, format!("{}\n", lines.join("\n"))).expect("write agy transcript");
    set_mtime(&transcript, mtime);
    transcript
}

fn write_agy_child(agy_root: &Path, child_id: &str, open_turn: bool, mtime: SystemTime) -> PathBuf {
    let transcript = antigravity_transcript_path(agy_root, child_id);
    fs::create_dir_all(transcript.parent().expect("child parent")).expect("create child dir");
    let mut lines = vec![
        r#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-11-30T10:00:03Z","content":"<SYSTEM_MESSAGE>Run audit</SYSTEM_MESSAGE>"}"#.to_owned(),
    ];
    if !open_turn {
        lines.push(
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T10:00:08Z","model":"gemini-4-neon-high","content":"Audit done."}"#.to_owned(),
        );
    }
    fs::write(&transcript, format!("{}\n", lines.join("\n"))).expect("write agy child");
    set_mtime(&transcript, mtime);
    transcript
}

#[test]
fn active_beats_idle_same_source_and_cross_source() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let agy_root = tmp.path().join("agy");
    let project = "/Users/dev/active-vs-idle";
    let now = SystemTime::now();

    // Same source (Claude): active (60s ago) beats idle (5s ago) and stale open-turn (600s ago).
    write_claude_session(
        &claude_root,
        project,
        "claude-idle-newest",
        Some(project),
        false,
        now - Duration::from_secs(5),
    );
    write_claude_session(
        &claude_root,
        project,
        "claude-active-older",
        Some(project),
        true,
        now - Duration::from_secs(60),
    );
    write_claude_session(
        &claude_root,
        project,
        "claude-stale-open",
        Some(project),
        true,
        now - Duration::from_secs(600),
    );

    let det = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect claude");
    assert_eq!(det.chosen.session.as_str(), "claude-active-older");
    assert!(det.active);
    assert_eq!(det.chosen.precedence, Precedence::CurrentDirectory);
    assert_eq!(det.candidates.len(), 3);
    assert_eq!(
        det.candidates
            .iter()
            .map(|c| (c.session.session.as_str(), c.active))
            .collect::<Vec<_>>(),
        vec![
            ("claude-active-older", true),
            ("claude-idle-newest", false),
            ("claude-stale-open", false),
        ]
    );

    // Cross-source: active Antigravity (45s ago) beats newer idle Claude (2s ago).
    let claude_root2 = tmp.path().join("claude2");
    write_claude_session(
        &claude_root2,
        project,
        "claude-idle",
        Some(project),
        false,
        now - Duration::from_secs(2),
    );
    write_agy_session(
        &agy_root,
        project,
        "11111111-1111-4111-8111-111111111111",
        true,
        &[],
        now - Duration::from_secs(45),
    );

    let det_agy = detect_multi(
        Some(&claude_root2),
        Some(&agy_root),
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect cross-source agy wins");
    assert_eq!(det_agy.chosen.source, SourceKind::Antigravity);
    assert_eq!(
        det_agy.chosen.session.as_str(),
        "11111111-1111-4111-8111-111111111111"
    );
    assert!(det_agy.active);

    // Cross-source: active Claude (45s ago) beats newer idle Antigravity (2s ago).
    let claude_root3 = tmp.path().join("claude3");
    let agy_root3 = tmp.path().join("agy3");
    write_claude_session(
        &claude_root3,
        project,
        "claude-active",
        Some(project),
        true,
        now - Duration::from_secs(45),
    );
    write_agy_session(
        &agy_root3,
        project,
        "22222222-2222-4222-8222-222222222222",
        false,
        &[],
        now - Duration::from_secs(2),
    );

    let det_claude = detect_multi(
        Some(&claude_root3),
        Some(&agy_root3),
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect cross-source claude wins");
    assert_eq!(det_claude.chosen.source, SourceKind::Claude);
    assert_eq!(det_claude.chosen.session.as_str(), "claude-active");
    assert!(det_claude.active);
}

#[test]
fn claude_silent_main_with_running_subagent_beats_idle_session() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let project = "/Users/dev/subagent-test";
    let now = SystemTime::now();

    // Idle session written just 2 seconds ago.
    write_claude_session(
        &claude_root,
        project,
        "idle-recent",
        Some(project),
        false,
        now - Duration::from_secs(2),
    );

    // Session whose main transcript has been silent for 10 minutes (cold),
    // but has an actively running subagent written 5 seconds ago.
    let silent_main = write_claude_session(
        &claude_root,
        project,
        "silent-main-hot-subagent",
        Some(project),
        false,
        now - Duration::from_secs(600),
    );
    let sub_time = now - Duration::from_secs(5);
    write_claude_subagent(
        &silent_main,
        "running01",
        Some(r#"{"agentType":"research","description":"Scanning"}"#),
        sub_time,
        Some(sub_time),
    );

    // Session with only finished/stopped subagents (even with fresh mtime) stays idle.
    let finished_main_time = now - Duration::from_secs(500);
    let finished_main = write_claude_session(
        &claude_root,
        project,
        "finished-subagents-only",
        Some(project),
        false,
        finished_main_time,
    );
    write_claude_subagent(
        &finished_main,
        "done01",
        Some(r#"{"finished":true}"#),
        now - Duration::from_secs(1),
        Some(now - Duration::from_secs(1)),
    );
    write_claude_subagent(
        &finished_main,
        "stopped01",
        Some(r#"{"stoppedByUser":true}"#),
        now - Duration::from_secs(1),
        Some(now - Duration::from_secs(1)),
    );

    let det = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect silent main with running subagent");

    assert_eq!(det.chosen.session.as_str(), "silent-main-hot-subagent");
    assert!(det.active);
    // effective_mtime must reflect the running subagent's mtime, not the 600s-old main file.
    assert!(det.effective_mtime > now - Duration::from_secs(20));

    let finished_cand = det
        .candidates
        .iter()
        .find(|c| c.session.session.as_str() == "finished-subagents-only")
        .expect("finished candidate present");
    assert!(!finished_cand.active);
    assert!(finished_cand.effective_mtime < now - Duration::from_secs(400));
}

#[test]
fn antigravity_running_child_subagent_marks_session_active_and_updates_effective_mtime() {
    let tmp = TempDir::new();
    let agy_root = tmp.path().join("agy");
    let project = "/Users/dev/agy-subagents";
    let now = SystemTime::now();

    let main_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let running_child = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let done_child = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    let idle_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

    // Main closed its own turn 90s ago, but spawned a child that is still running (3s ago)
    // and another child that finished (1s ago).
    write_agy_session(
        &agy_root,
        project,
        main_id,
        false,
        &[running_child, done_child],
        now - Duration::from_secs(90),
    );
    write_agy_child(&agy_root, running_child, true, now - Duration::from_secs(3));
    write_agy_child(&agy_root, done_child, false, now - Duration::from_secs(1));

    // Newer idle session (2s ago) with no running children.
    write_agy_session(
        &agy_root,
        project,
        idle_id,
        false,
        &[],
        now - Duration::from_secs(2),
    );

    let det = detect_multi(
        None,
        Some(&agy_root),
        SourceChoice::Antigravity,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect agy with running child");

    assert_eq!(det.chosen.session.as_str(), main_id);
    assert!(det.active);
    assert!(det.effective_mtime > now - Duration::from_secs(10));
}

#[test]
fn antigravity_first_turn_without_conversation_id_detected() {
    let tmp = TempDir::new();
    let agy_root = tmp.path().join("agy");
    copy_dir(&fixture("agy_first_turn_no_id"), &agy_root);

    let now = SystemTime::now();
    let transcript = antigravity_transcript_path(&agy_root, "55555555-5555-4555-8555-555555555555");
    set_mtime(&transcript, now - Duration::from_secs(5));

    let det = detect_multi(
        None,
        Some(&agy_root),
        SourceChoice::Auto,
        Path::new("/Users/dev/proj-new"),
        None,
        now,
        STALENESS,
    )
    .expect("detect 1-turn agy session");

    assert_eq!(det.chosen.source, SourceKind::Antigravity);
    assert_eq!(
        det.chosen.session.as_str(),
        "55555555-5555-4555-8555-555555555555"
    );
    assert_eq!(det.chosen.directory.as_deref(), Some("/Users/dev/proj-new"));
    assert_eq!(det.ancestor_depth, 0);
}

#[test]
fn symlinked_cwd_canonicalization_works_for_claude_and_antigravity() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let agy_root = tmp.path().join("agy");
    let now = SystemTime::now();

    let real_repo = tmp.path().join("real-repo");
    fs::create_dir_all(&real_repo).expect("create real repo");
    let link_repo = tmp.path().join("link-repo");
    symlink(&real_repo, &link_repo).expect("create symlink");

    let canonical_real = fs::canonicalize(&real_repo).expect("canonicalize real");
    let canonical_str = canonical_real.to_string_lossy().into_owned();
    let raw_real_str = real_repo.to_string_lossy().into_owned();

    // Claude session stored under canonical path; queried via symlink path (with trailing slash).
    write_claude_session(
        &claude_root,
        &canonical_str,
        "claude-canon",
        Some(&canonical_str),
        true,
        now - Duration::from_secs(10),
    );
    // Antigravity session stored under raw (potentially /var vs /private/var) real path.
    write_agy_session(
        &agy_root,
        &raw_real_str,
        "12345678-1234-4123-8123-1234567890ab",
        false,
        &[],
        now - Duration::from_secs(20),
    );

    let link_with_slash = PathBuf::from(format!("{}/", link_repo.display()));
    let cands = list_candidates_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        &link_with_slash,
        None,
        now,
        STALENESS,
    )
    .expect("list via symlink");

    assert_eq!(cands.len(), 2);
    assert_eq!(cands[0].session.source, SourceKind::Claude);
    assert_eq!(cands[0].session.session.as_str(), "claude-canon");
    assert_eq!(cands[0].ancestor_depth, 0);
    assert_eq!(cands[1].session.source, SourceKind::Antigravity);
    assert_eq!(cands[1].ancestor_depth, 0);
}

#[test]
fn subdirectory_ancestor_walk_and_git_and_home_boundaries() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let agy_root = tmp.path().join("agy");
    let now = SystemTime::now();

    // Layout:
    //   fake_home/                 <- has a $HOME session (must NOT match from inside fake_home)
    //   fake_home/outer/           <- has an outer session
    //   fake_home/outer/repo/.git/ <- git dir boundary
    //   fake_home/outer/repo/a/b/  <- target subdir
    //   fake_home/outer/wt/.git    <- git file (worktree) boundary
    //   fake_home/outer/wt/sub/    <- target subdir inside worktree
    //   fake_home/no-git/deep/sub/ <- no git marker, stops strictly below fake_home
    let fake_home = tmp.path().join("fake_home");
    let outer = fake_home.join("outer");
    let repo = outer.join("repo");
    let repo_sub = repo.join("a/b");
    let wt = outer.join("wt");
    let wt_sub = wt.join("sub");
    let no_git_sub = fake_home.join("no-git/deep/sub");

    fs::create_dir_all(repo.join(".git")).expect("create .git dir");
    fs::create_dir_all(&repo_sub).expect("create repo sub");
    fs::create_dir_all(&wt_sub).expect("create wt sub");
    fs::write(wt.join(".git"), "gitdir: ../repo/.git/worktrees/wt\n").expect("create .git file");
    fs::create_dir_all(&no_git_sub).expect("create no-git sub");

    let home_str = fake_home.to_string_lossy().into_owned();
    let outer_str = outer.to_string_lossy().into_owned();
    let repo_str = repo.to_string_lossy().into_owned();

    write_claude_session(
        &claude_root,
        &home_str,
        "home-session",
        Some(&home_str),
        true,
        now - Duration::from_secs(1),
    );
    write_claude_session(
        &claude_root,
        &outer_str,
        "outer-session",
        Some(&outer_str),
        true,
        now - Duration::from_secs(2),
    );

    // 1. Inside repo/a/b with NO session in repo: stops at repo/.git, NEVER escapes to outer/.
    let err = detect_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        &repo_sub,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .unwrap_err();
    assert!(matches!(err, DiscoveryError::NoSession { .. }), "{err:?}");

    // 2. Inside wt/sub with `.git` file: stops at wt/.git, NEVER escapes to outer/.
    let err_wt = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &wt_sub,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .unwrap_err();
    assert!(
        matches!(err_wt, DiscoveryError::NoSession { .. }),
        "{err_wt:?}"
    );

    // 3. Inside repo root itself (depth 0 has .git): stops at depth 0, never escapes to outer/.
    let err_root = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &repo,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .unwrap_err();
    assert!(
        matches!(err_root, DiscoveryError::NoSession { .. }),
        "{err_root:?}"
    );

    // 4. Add a session in repo/: walking up from repo/a/b finds it at depth 2 and still excludes outer/.
    write_agy_session(
        &agy_root,
        &repo_str,
        "77777777-7777-4777-8777-777777777777",
        false,
        &[],
        now - Duration::from_secs(30),
    );
    let det_repo = detect_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        &repo_sub,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .expect("find repo session from subdir");
    assert_eq!(
        det_repo.chosen.session.as_str(),
        "77777777-7777-4777-8777-777777777777"
    );
    assert_eq!(det_repo.ancestor_depth, 2);
    assert_eq!(det_repo.matched_dir, repo);
    assert_eq!(det_repo.candidates.len(), 1, "outer/ must not be included");

    // 5. No-git subdir strictly inside fake_home: stops strictly below fake_home, never matches home-session.
    let err_home = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &no_git_sub,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .unwrap_err();
    assert!(
        matches!(err_home, DiscoveryError::NoSession { .. }),
        "{err_home:?}"
    );

    // 6. When target_dir == fake_home (depth 0), depth 0 IS evaluated and finds home-session!
    let det_home = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &fake_home,
        Some(&fake_home),
        now,
        STALENESS,
    )
    .expect("evaluate depth 0 when target == home");
    assert_eq!(det_home.chosen.session.as_str(), "home-session");
    assert_eq!(det_home.ancestor_depth, 0);

    // 7. When target_dir == "/", depth 0 IS evaluated; when walking from "/unmatched/sub", "/" is not matched.
    write_claude_session(
        &claude_root,
        "/",
        "root-session",
        Some("/"),
        false,
        now - Duration::from_secs(10),
    );
    let det_fs_root = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new("/"),
        Some(&fake_home),
        now,
        STALENESS,
    )
    .expect("depth 0 at /");
    assert_eq!(det_fs_root.chosen.session.as_str(), "root-session");
    assert_eq!(det_fs_root.ancestor_depth, 0);

    let err_no_escape_root = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new("/nonexistent-dir/sub"),
        Some(&fake_home),
        now,
        STALENESS,
    )
    .unwrap_err();
    assert!(matches!(
        err_no_escape_root,
        DiscoveryError::NoSession { .. }
    ));
}

#[test]
fn lossy_claude_encoding_collision_guard_disambiguates_by_cwd() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let now = SystemTime::now();

    // Both `/Users/dev/proj-a` and `/Users/dev/proj_a` encode to `-Users-dev-proj-a`.
    assert_eq!(
        project_dir_name("/Users/dev/proj-a"),
        project_dir_name("/Users/dev/proj_a")
    );

    write_claude_session(
        &claude_root,
        "/Users/dev/proj_a",
        "underscore-active",
        Some("/Users/dev/proj_a"),
        true,
        now - Duration::from_secs(2),
    );
    write_claude_session(
        &claude_root,
        "/Users/dev/proj-a",
        "hyphen-idle",
        Some("/Users/dev/proj-a"),
        false,
        now - Duration::from_secs(30),
    );
    // Fixture without a `cwd` field stays compatible and is kept.
    write_claude_session(
        &claude_root,
        "/Users/dev/proj-a",
        "legacy-no-cwd",
        None,
        false,
        now - Duration::from_secs(60),
    );

    let det_hyphen = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new("/Users/dev/proj-a"),
        None,
        now,
        STALENESS,
    )
    .expect("detect hyphen dir");
    assert_eq!(det_hyphen.chosen.session.as_str(), "hyphen-idle");
    let ids: Vec<&str> = det_hyphen
        .candidates
        .iter()
        .map(|c| c.session.session.as_str())
        .collect();
    assert_eq!(ids, vec!["hyphen-idle", "legacy-no-cwd"]);

    let det_underscore = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new("/Users/dev/proj_a"),
        None,
        now,
        STALENESS,
    )
    .expect("detect underscore dir");
    assert_eq!(det_underscore.chosen.session.as_str(), "underscore-active");
    let ids_u: Vec<&str> = det_underscore
        .candidates
        .iter()
        .map(|c| c.session.session.as_str())
        .collect();
    assert_eq!(ids_u, vec!["underscore-active", "legacy-no-cwd"]);
}

#[test]
fn source_filtering_detect_with_root_tie_breaking_and_error_reporting() {
    let tmp = TempDir::new();
    let combined_root = tmp.path().join("combined");
    let project = "/Users/dev/tie-break";
    let now = SystemTime::now();
    let exact_time = now - Duration::from_secs(20);

    // Exact same mtime and active status across Claude (two files) & Antigravity.
    write_claude_session(
        &combined_root,
        project,
        "session-a",
        Some(project),
        true,
        exact_time,
    );
    write_claude_session(
        &combined_root,
        project,
        "session-z",
        Some(project),
        true,
        exact_time,
    );
    write_agy_session(
        &combined_root,
        project,
        "99999999-9999-4999-8999-999999999999",
        true,
        &[],
        exact_time,
    );

    // detect_with_root(Auto) sees both roots in combined_root; Claude beats Antigravity on tie,
    // and lexicographically greater path (`session-z.jsonl`) beats `session-a.jsonl`.
    let det_auto = detect_with_root(
        &combined_root,
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("combined auto");
    assert_eq!(det_auto.candidates.len(), 3);
    assert_eq!(det_auto.chosen.source, SourceKind::Claude);
    assert_eq!(det_auto.chosen.session.as_str(), "session-z");
    assert_eq!(det_auto.candidates[1].session.session.as_str(), "session-a");
    assert_eq!(
        det_auto.candidates[2].session.source,
        SourceKind::Antigravity
    );

    // SourceChoice::Antigravity filters strictly to Antigravity.
    let det_agy = detect_with_root(
        &combined_root,
        SourceChoice::Antigravity,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("combined agy only");
    assert_eq!(det_agy.candidates.len(), 1);
    assert_eq!(det_agy.chosen.source, SourceKind::Antigravity);

    // SourceChoice::Claude filters strictly to Claude.
    let det_claude = detect_with_root(
        &combined_root,
        SourceChoice::Claude,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("combined claude only");
    assert_eq!(det_claude.candidates.len(), 2);
    assert!(
        det_claude
            .candidates
            .iter()
            .all(|c| c.session.source == SourceKind::Claude)
    );

    // Missing one root is cleanly ignored when the other exists.
    let missing = tmp.path().join("does-not-exist");
    let det_missing = detect_multi(
        Some(&missing),
        Some(&combined_root),
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("ignore missing claude root");
    assert_eq!(det_missing.chosen.source, SourceKind::Antigravity);

    // detect_with_root on an Antigravity-only root auto-detects Antigravity layout.
    let agy_only = tmp.path().join("agy-only");
    write_agy_session(
        &agy_only,
        project,
        "88888888-8888-4888-8888-888888888888",
        false,
        &[],
        exact_time,
    );
    let det_agy_only = detect_with_root(
        &agy_only,
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("agy-only root layout");
    assert_eq!(det_agy_only.chosen.source, SourceKind::Antigravity);

    // 0 candidates -> list_candidates_multi returns Ok(empty), detect_multi returns NoSession listing searched paths.
    let empty_claude = tmp.path().join("empty-claude");
    let empty_agy = tmp.path().join("empty-agy");
    let none = list_candidates_multi(
        Some(&empty_claude),
        Some(&empty_agy),
        SourceChoice::Auto,
        Path::new("/Users/dev/nowhere"),
        Some(Path::new("/Users/dev")),
        now,
        STALENESS,
    )
    .expect("empty list is Ok");
    assert!(none.is_empty());

    let err = detect_multi(
        Some(&empty_claude),
        Some(&empty_agy),
        SourceChoice::Auto,
        Path::new("/Users/dev/nowhere"),
        Some(Path::new("/Users/dev")),
        now,
        STALENESS,
    )
    .unwrap_err();
    match err {
        DiscoveryError::NoSession { searched } => {
            let text = searched.display().to_string();
            assert!(text.contains("-Users-dev-nowhere"), "{text}");
            assert!(text.contains("empty-agy/brain"), "{text}");
        }
        other => panic!("expected NoSession, got {other:?}"),
    }
}

#[test]
fn depth_ranking_prefers_closer_ancestor_within_same_active_tier() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let now = SystemTime::now();

    let parent = tmp.path().join("proj");
    let child = parent.join("sub");
    fs::create_dir_all(&child).expect("create subdir");

    let parent_str = parent.to_string_lossy().into_owned();
    let child_str = child.to_string_lossy().into_owned();

    // Parent has a newer idle session; child has an older idle session -> depth 0 wins over depth 1.
    write_claude_session(
        &claude_root,
        &parent_str,
        "parent-idle-newer",
        Some(&parent_str),
        false,
        now - Duration::from_secs(2),
    );
    write_claude_session(
        &claude_root,
        &child_str,
        "child-idle-older",
        Some(&child_str),
        false,
        now - Duration::from_secs(60),
    );

    let det = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &child,
        Some(tmp.path()),
        now,
        STALENESS,
    )
    .expect("depth 0 beats depth 1");
    assert_eq!(det.chosen.session.as_str(), "child-idle-older");
    assert_eq!(det.ancestor_depth, 0);

    // Now add an active session in parent -> active (depth 1) beats idle (depth 0)!
    write_claude_session(
        &claude_root,
        &parent_str,
        "parent-active",
        Some(&parent_str),
        true,
        now - Duration::from_secs(40),
    );
    let det2 = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        &child,
        Some(tmp.path()),
        now,
        STALENESS,
    )
    .expect("active depth 1 beats idle depth 0");
    assert_eq!(det2.chosen.session.as_str(), "parent-active");
    assert!(det2.active);
    assert_eq!(det2.ancestor_depth, 1);
}

#[test]
fn permission_denied_propagates_cleanly() {
    // Running as root ignores POSIX chmod 000; skip only in that case.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }

    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let project = "/Users/dev/locked";
    let locked_dir = claude_root.join("projects").join(project_dir_name(project));
    fs::create_dir_all(&locked_dir).expect("create locked dir");
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let res = detect_multi(
        Some(&claude_root),
        None,
        SourceChoice::Claude,
        Path::new(project),
        None,
        SystemTime::now(),
        STALENESS,
    );

    // Restore permissions before assertions so TempDir cleanup succeeds.
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).expect("chmod 755");

    assert!(
        matches!(res, Err(DiscoveryError::PermissionDenied { .. })),
        "expected PermissionDenied, got {res:?}"
    );
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, (bool, u64, SystemTime)> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (bool, u64, SystemTime)>) {
        let meta = fs::symlink_metadata(dir).expect("stat dir");
        out.insert(
            dir.strip_prefix(base).expect("strip").to_path_buf(),
            (meta.is_dir(), meta.len(), meta.modified().expect("mtime")),
        );
        if meta.is_dir() {
            for entry in fs::read_dir(dir).expect("read_dir") {
                let entry = entry.expect("entry");
                walk(base, &entry.path(), out);
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

#[test]
fn read_only_invariant_leaves_roots_and_sqlite_stubs_untouched() {
    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude");
    let agy_root = tmp.path().join("agy");
    copy_dir(&fixture("session_basic"), &claude_root);
    copy_dir(&fixture("agy_with_sqlite_stub"), &agy_root);

    let now = SystemTime::now();
    // Keep transcripts fresh so full inspection paths run too.
    let claude_main = claude_root
        .join("projects/-Users-dev-proj-demo")
        .join(format!("{SESSION}.jsonl"));
    set_mtime(&claude_main, now - Duration::from_secs(10));

    let before_claude = snapshot_tree(&claude_root);
    let before_agy = snapshot_tree(&agy_root);

    let _ = detect_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        Path::new("/Users/dev/proj-demo"),
        None,
        now,
        STALENESS,
    )
    .expect("detect succeeds");

    let _ = list_candidates_multi(
        Some(&claude_root),
        Some(&agy_root),
        SourceChoice::Auto,
        Path::new("/Users/dev/proj-demo"),
        None,
        now,
        STALENESS,
    )
    .expect("list succeeds");

    assert_eq!(before_claude, snapshot_tree(&claude_root));
    assert_eq!(before_agy, snapshot_tree(&agy_root));
}

#[test]
fn antigravity_active_swarm_worker_keeps_waiting_coordinator_active() {
    let tmp = TempDir::new();
    let agy_root = tmp.path().join("agy");
    let project = "/Users/dev/agy-swarm-active";
    let now = SystemTime::now();

    let coord_id = "92000000-0000-4000-8000-000000000000";
    let worker_id = "92000000-0000-4000-8000-000000000001";
    let newer_idle_id = "92000000-0000-4000-8000-000000000002";

    append_agy_history(
        &agy_root,
        &format!(
            r#"{{"display":"/swarm build","timestamp":1796037300000,"workspace":"{project}","conversationId":"{coord_id}"}}"#
        ),
    );
    let coord_path = antigravity_transcript_path(&agy_root, coord_id);
    fs::create_dir_all(coord_path.parent().expect("coord parent")).expect("create coord dir");
    let coord_lines = [
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-30T11:30:00Z","content":"<USER_REQUEST>\n/swarm build\n</USER_REQUEST>"}"#.to_owned(),
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T11:30:02Z","model":"gemini-4-neon-high","tool_calls":[{"name":"swarm","args":{"action":"\"add\"","brief":"\"Implement feature\"","name":"\"worker-dev\""}}]}"#.to_owned(),
        format!(
            r#"{{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-11-30T11:30:03Z","content":"Created At: 2026-11-30T08:30:03-03:00\n{{\"status\":\"added\",\"name\":\"worker-dev\",\"model\":\"gemini-4-neon-high\",\"conversation_id\":\"{worker_id}\"}}"}}"#
        ),
        r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T11:30:05Z","model":"gemini-4-neon-high","tool_calls":[{"name":"swarm_wait","args":{"mentions_only":"true","since":"1"}}]}"#.to_owned(),
    ];
    fs::write(&coord_path, format!("{}\n", coord_lines.join("\n"))).expect("write coord");
    // Coordinator parked on swarm_wait 90s ago; worker is actively running 3s ago.
    set_mtime(&coord_path, now - Duration::from_secs(90));
    write_agy_child(&agy_root, worker_id, true, now - Duration::from_secs(3));

    // Newer idle Antigravity session (1s ago) without active workers.
    write_agy_session(
        &agy_root,
        project,
        newer_idle_id,
        false,
        &[],
        now - Duration::from_secs(1),
    );

    let det = detect_multi(
        None,
        Some(&agy_root),
        SourceChoice::Auto,
        Path::new(project),
        None,
        now,
        STALENESS,
    )
    .expect("detect swarm session");

    assert_eq!(det.chosen.session.as_str(), coord_id);
    assert!(
        det.active,
        "running swarm worker must keep waiting coordinator marked active"
    );
    assert!(det.effective_mtime > now - Duration::from_secs(10));
}
