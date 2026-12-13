//! 4.2 and 4.3: the anticorruption layer over the real fixtures.
//! No test reads `~/.claude`.

use chrono::{TimeZone, Utc};
use monitor::translation::Translator;
use monitor_domain::{Event, SessionId, Tokens};
use std::fs;
use std::path::PathBuf;

const SESSION: &str = "5e55105e-0000-4000-8000-000000000001";

fn transcript(fixture: &str) -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "..",
        "tests",
        "fixtures",
        fixture,
        "projects",
        "-Users-dev-proj-demo",
        &format!("{SESSION}.jsonl"),
    ]
    .iter()
    .collect();
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn translate(fixture: &str) -> (Vec<Event>, Translator) {
    let mut translator = Translator::new();
    let events = transcript(fixture)
        .lines()
        .flat_map(|line| translator.feed(line))
        .collect();
    (events, translator)
}

fn name(event: &Event) -> &'static str {
    match event {
        Event::SessionStart { .. } => "session",
        Event::UserPrompt { .. } => "prompt",
        Event::AssistantTurn { .. } => "turn",
        Event::ToolUseStart { .. } => "use",
        Event::ToolResult { .. } => "result",
        Event::SubagentStart { .. } => "agent",
        Event::SubagentEnd { .. } => "agent_end",
        Event::TurnEnd { .. } => "turn_end",
        Event::SessionColor { .. } => "session_color",
        Event::SessionTitle { .. } => "session_title",
    }
}

#[test]
fn translation_basic() {
    let (events, translator) = translate("session_basic");
    let sequence: Vec<_> = events.iter().map(name).collect();
    assert_eq!(
        sequence,
        [
            "session",
            "prompt",
            "session_title",
            "turn",
            "use",
            "result",
            "turn",
            "use",
            "result",
            "turn",
            "agent",
            "use",
            "result",
            "result",
            "turn_end"
        ]
    );
    // The `isMeta: true` reminder did not become a prompt; it ended up among the unrecognized ones.
    // `ai-title` on line 14 is recognized as `session_title` (19 unrecognized lines remain).
    assert_eq!(events.iter().filter(|e| name(e) == "prompt").count(), 1);
    assert_eq!(translator.unrecognized, 19);
    assert_eq!(translator.malformed, 0);

    assert_eq!(
        events[0],
        Event::SessionStart {
            timestamp: Utc
                .with_ymd_and_hms(2026, 11, 20, 18, 44, 32)
                .single()
                .expect("data")
                + chrono::TimeDelta::milliseconds(754),
            session: SessionId::new(SESSION),
            directory: Some("/Users/dev/proj-demo".into()),
            git_branch: Some("main".into()),
            version: Some("2.1.329".into()),
            platform: Some(monitor_domain::SessionPlatform::ClaudeCode),
        }
    );

    let turns: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::AssistantTurn {
                model,
                effort,
                advisor,
                tokens,
                ..
            } => Some((model.clone(), effort.clone(), advisor.clone(), *tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(turns.len(), 3);
    for (model, effort, advisor, _) in &turns {
        assert_eq!(model.as_deref(), Some("claude-opus-5"));
        assert_eq!(effort.as_deref(), Some("high"));
        assert_eq!(advisor.as_deref(), Some("claude-opus-5-5"));
    }
    let sum = turns
        .iter()
        .filter_map(|(.., t)| *t)
        .fold((0, 0, 0, 0), |a, t: Tokens| {
            (
                a.0 + t.input,
                a.1 + t.output,
                a.2 + t.cache_read,
                a.3 + t.cache_creation,
            )
        });
    assert_eq!(sum, (6, 4_784, 142_282, 29_712));
}

#[test]
fn tolerance_invalid_json() {
    let (events, translator) = translate("session_invalid_json");
    // A tool-use line of `session_basic` turned into garbage: 15 - 1 events.
    assert_eq!(translator.malformed, 1);
    assert_eq!(events.len(), 14);
    assert_eq!(translator.unrecognized, 19);
}

#[test]
fn tolerance_truncated_tail() {
    let (events, translator) = translate("session_truncated_tail");
    // The last line (end of turn) was cut: 15 - 1 events.
    assert_eq!(translator.malformed, 1);
    assert_eq!(events.len(), 14);
    assert_eq!(translator.unrecognized, 19);
}

#[test]
fn tolerance_unknown_type() {
    let (events, translator) = translate("session_unknown_type");
    assert_eq!(translator.malformed, 0);
    assert_eq!(events.len(), 15);
    assert_eq!(translator.unrecognized, 20);
}

#[test]
fn tolerance_known_without_expected_fields_and_malformed() {
    let mut translator = Translator::new();
    assert!(
        translator
            .feed(r#"{"type":"assistant","timestamp":"2026-11-20T18:00:00Z"}"#)
            .is_empty()
    );
    assert!(
        translator
            .feed(r#"{"type":"user","message":{"content":"x"}}"#)
            .is_empty()
    );
    assert_eq!(translator.malformed, 2);
    assert_eq!(translator.unrecognized, 0);
}
