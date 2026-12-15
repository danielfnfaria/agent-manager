//! 6.1 to 6.3: directory name, precedences and boundary errors.
//! Uses copies of the fixtures in a temporary directory; never `~/.claude`.

mod common;

use common::*;
use monitor::discovery::{DiscoveryError, Precedence, Request, project_dir_name, resolve};
use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[test]
fn directory_name_table() {
    let cases = [
        ("/Users/dev/proj.demo", "-Users-dev-proj-demo"),
        ("/Users/dev/my project", "-Users-dev-my-project"),
        ("/Users/dev/my-project", "-Users-dev-my-project"),
        ("/Users/dev/ação", "-Users-dev-ação"),
        ("/a//b", "-a--b"),
        ("/tmp/x_y", "-tmp-x-y"),
    ];
    for (entry, expected) in cases {
        assert_eq!(project_dir_name(entry), expected, "{entry}");
    }
}

fn adjust_mtime(path: &Path, seconds_ago: u64) {
    let t = SystemTime::now() - Duration::from_secs(seconds_ago);
    let f = File::options().write(true).open(path).unwrap();
    f.set_times(FileTimes::new().set_modified(t)).unwrap();
}

const OLD: &str = "5e55105e-0000-4000-8000-000000000001";
const MIDDLE: &str = "5e55105e-0000-4000-8000-000000000002";
const NEW: &str = "5e55105e-0000-4000-8000-000000000003";

/// Root with two project folders: `-Users-dev-proj-demo` (3 sessions) and
/// `-Users-dev-other` (1 session that is even more recent).
fn build() -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    copy_dir(&fixture("session_basic"), &root);
    let demo = root.join("projects/-Users-dev-proj-demo");
    fs::copy(
        demo.join(format!("{OLD}.jsonl")),
        demo.join(format!("{MIDDLE}.jsonl")),
    )
    .unwrap();
    fs::copy(
        demo.join(format!("{OLD}.jsonl")),
        demo.join(format!("{NEW}.jsonl")),
    )
    .unwrap();
    let other = root.join("projects/-Users-dev-other");
    fs::create_dir_all(&other).unwrap();
    let other_id = "0e0e0e0e-0000-4000-8000-0000000000aa";
    fs::copy(
        demo.join(format!("{OLD}.jsonl")),
        other.join(format!("{other_id}.jsonl")),
    )
    .unwrap();
    adjust_mtime(&demo.join(format!("{OLD}.jsonl")), 300);
    adjust_mtime(&demo.join(format!("{MIDDLE}.jsonl")), 200);
    adjust_mtime(&demo.join(format!("{NEW}.jsonl")), 100);
    adjust_mtime(&other.join(format!("{other_id}.jsonl")), 10);
    (tmp, root)
}

fn request() -> Request {
    Request {
        current_dir: PathBuf::from("/Users/dev/proj.demo"),
        ..Request::default()
    }
}

#[test]
fn discovery_current_directory_picks_the_most_recent() {
    let (_t, root) = build();
    let r = resolve(&root, &request()).unwrap();
    assert_eq!(r.precedence, Precedence::CurrentDirectory);
    assert_eq!(r.session.as_str(), NEW);
    assert!(
        r.path
            .ends_with(format!("-Users-dev-proj-demo/{NEW}.jsonl"))
    );
}

#[test]
fn discovery_identifier_picks_a_session_that_is_not_the_most_recent() {
    let (_t, root) = build();
    let p = Request {
        session: Some(MIDDLE.into()),
        ..request()
    };
    let r = resolve(&root, &p).unwrap();
    assert_eq!(r.precedence, Precedence::SessionIdentifier);
    assert_eq!(r.session.as_str(), MIDDLE);
    // It also finds a session from another project that is not the current directory's.
    let p = Request {
        session: Some("0e0e0e0e-0000-4000-8000-0000000000aa".into()),
        ..request()
    };
    let r = resolve(&root, &p).unwrap();
    assert!(r.path.to_string_lossy().contains("-Users-dev-other"));
}

#[test]
fn discovery_explicit_project_wins_over_current_directory() {
    let (_t, root) = build();
    let p = Request {
        project: Some(PathBuf::from("/Users/dev/other")),
        current_dir: PathBuf::from("/Users/dev/proj.demo"),
        ..Request::default()
    };
    let r = resolve(&root, &p).unwrap();
    assert_eq!(r.precedence, Precedence::ProjectDirectory);
    assert!(r.path.to_string_lossy().contains("-Users-dev-other"));
}

#[test]
fn discovery_each_precedence_wins_over_the_next() {
    let (_t, root) = build();
    let demo = root.join("projects/-Users-dev-proj-demo");
    let arquivo = demo.join(format!("{OLD}.jsonl"));
    let all = Request {
        file: Some(arquivo.clone()),
        session: Some(MIDDLE.into()),
        project: Some(PathBuf::from("/Users/dev/other")),
        current_dir: PathBuf::from("/Users/dev/proj.demo"),
    };
    let r = resolve(&root, &all).unwrap();
    assert_eq!(
        (r.precedence, r.path.clone()),
        (Precedence::ExplicitFile, arquivo)
    );

    let r = resolve(
        &root,
        &Request {
            file: None,
            ..all.clone()
        },
    )
    .unwrap();
    assert_eq!(
        (r.precedence, r.session.as_str()),
        (Precedence::SessionIdentifier, MIDDLE)
    );

    let r = resolve(
        &root,
        &Request {
            file: None,
            session: None,
            ..all.clone()
        },
    )
    .unwrap();
    assert_eq!(r.precedence, Precedence::ProjectDirectory);
    assert!(r.path.to_string_lossy().contains("-Users-dev-other"));

    let r = resolve(
        &root,
        &Request {
            project: None,
            file: None,
            session: None,
            ..all
        },
    )
    .unwrap();
    assert_eq!(
        (r.precedence, r.session.as_str()),
        (Precedence::CurrentDirectory, NEW)
    );
}

#[test]
fn discovery_ignores_subagent_transcripts() {
    let (_t, root) = build();
    let demo = root.join("projects/-Users-dev-proj-demo");
    // A subagent with a very fresh mtime must not be chosen as the session.
    let sub = demo.join(format!("{OLD}/subagents/agent-a1b2c3d4e5f607182.jsonl"));
    adjust_mtime(&sub, 0);
    assert_eq!(resolve(&root, &request()).unwrap().session.as_str(), NEW);
}

#[test]
fn error_no_session_says_where_it_looked() {
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    fs::create_dir_all(root.join("projects")).unwrap();
    let error = resolve(&root, &request()).unwrap_err();
    let looked = root.join("projects/-Users-dev-proj-demo");
    assert_eq!(
        error,
        DiscoveryError::NoSession {
            searched: looked.clone()
        }
    );
    let text = error.to_string();
    assert!(text.contains("no session to observe"), "{text}");
    assert!(text.contains(&looked.display().to_string()), "{text}");
}

#[test]
fn error_nonexistent_explicit_target_without_falling_back_to_another_session() {
    let (_t, root) = build();
    let base = request(); // the current directory HAS sessions: it must not be used as a fallback

    let e = resolve(
        &root,
        &Request {
            file: Some("/does/not/exist.jsonl".into()),
            ..base.clone()
        },
    )
    .unwrap_err();
    assert!(
        matches!(e, DiscoveryError::TargetNotFound { kind: "file", .. }),
        "{e:?}"
    );
    assert!(e.to_string().contains("invalid target"), "{e}");
    assert!(e.to_string().contains("/does/not/exist.jsonl"), "{e}");

    let e = resolve(
        &root,
        &Request {
            session: Some("ghost".into()),
            ..base.clone()
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            e,
            DiscoveryError::TargetNotFound {
                kind: "session",
                ..
            }
        ),
        "{e:?}"
    );
    assert!(e.to_string().contains("ghost"), "{e}");

    let e = resolve(
        &root,
        &Request {
            project: Some("/x/y".into()),
            ..base.clone()
        },
    )
    .unwrap_err();
    assert!(matches!(
        e,
        DiscoveryError::TargetNotFound {
            kind: "project directory",
            ..
        }
    ));

    // An identifier with a separator does not escape `projects/`.
    let e = resolve(
        &root,
        &Request {
            session: Some("../x".into()),
            ..base
        },
    )
    .unwrap_err();
    assert!(matches!(e, DiscoveryError::TargetNotFound { .. }));
}

#[test]
fn default_claude_root_prefers_claude_config_dir_over_home() {
    use monitor::discovery::default_claude_root;
    use std::path::Path;

    let home = Path::new("/Users/dev");
    let custom = Path::new("/Users/dev/.claude-work");

    assert_eq!(
        default_claude_root(Some(home), Some(custom)),
        Some(custom.to_path_buf())
    );
    assert_eq!(
        default_claude_root(None, Some(custom)),
        Some(custom.to_path_buf())
    );
    assert_eq!(
        default_claude_root(Some(home), Some(Path::new(""))),
        Some(home.join(".claude"))
    );
    assert_eq!(
        default_claude_root(Some(home), None),
        Some(home.join(".claude"))
    );
    assert_eq!(default_claude_root(None, None), None);
}

#[test]
fn wait_new_claude_finds_timestamp_past_metadata_header_lines() {
    use monitor::discovery::{SourceChoice, WaitFilter, try_resolve_waiting_sources};
    use std::collections::HashSet;
    use std::time::{SystemTime, UNIX_EPOCH};

    let tmp = TempDir::new();
    let claude_root = tmp.path().join("claude-profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&project).unwrap();
    let encoded = project_dir_name(&project.to_string_lossy());
    let proj_dir = claude_root.join("projects").join(&encoded);
    fs::create_dir_all(&proj_dir).unwrap();

    // Old session excluded by snapshot + timestamp far in the past (even with 12 header lines).
    let old_path = proj_dir.join("old-session.jsonl");
    let mut old_lines: Vec<String> = (0..12)
        .map(|i| format!(r#"{{"type":"mode","seq":{i},"sessionId":"old-session"}}"#))
        .collect();
    old_lines.push(
        r#"{"type":"user","sessionId":"old-session","timestamp":"2020-01-01T00:00:00Z","message":{"role":"user","content":"old"}}"#
            .to_owned(),
    );
    fs::write(&old_path, old_lines.join("\n") + "\n").unwrap();

    // New session with 12 non-timestamped metadata header lines before the first `user` line.
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let new_path = proj_dir.join("new-session.jsonl");
    let mut new_lines: Vec<String> = (0..12)
        .map(|i| format!(r#"{{"type":"permission-mode","seq":{i},"sessionId":"new-session"}}"#))
        .collect();
    new_lines.push(
        r#"{"type":"user","sessionId":"new-session","timestamp":"2099-01-01T00:00:00Z","message":{"role":"user","content":"fresh"}}"#
            .to_owned(),
    );
    fs::write(&new_path, new_lines.join("\n") + "\n").unwrap();

    let mut excludes = HashSet::new();
    excludes.insert("unrelated-id".to_owned());
    let filter = WaitFilter {
        wait_new: true,
        after_ms: Some(now_ms),
        exclude_sessions: excludes,
    };
    let req = Request {
        project: Some(project.clone()),
        current_dir: project,
        ..Request::default()
    };

    let found = try_resolve_waiting_sources(
        Some(&claude_root),
        None,
        None,
        None,
        SourceChoice::Claude,
        &req,
        &filter,
    )
    .unwrap()
    .expect("new session should be detected despite >8 metadata header lines");
    assert_eq!(found.session.as_str(), "new-session");
}
