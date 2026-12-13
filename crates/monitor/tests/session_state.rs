//! 8.1 and 8.4: session state fold (tokens by distinct `message.id`,
//! reader restart without duplicating) and one-line log in chronological order.
//! Nothing here reads `~/.claude`.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::translation::Translator;
use monitor_domain::{AgentId, Event, Origin, SessionId, SessionState, Tokens};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn fixture_main(name: &str) -> PathBuf {
    fixture(name).join(format!("projects/-Users-dev-proj-demo/{SESSION}.jsonl"))
}

fn file_events(path: &std::path::Path) -> (Vec<Event>, Translator) {
    let mut translator = Translator::new();
    let events = fs::read_to_string(path)
        .unwrap()
        .lines()
        .flat_map(|l| translator.feed(l))
        .collect();
    (events, translator)
}

fn tokens(entry: u64, output: u64, cache_read: u64, cache_creation: u64) -> Tokens {
    Tokens {
        input: entry,
        output,
        cache_read,
        cache_creation,
    }
}

/// Sum **per line** (the error that D5 forbids), only to show its size.
fn sum_per_line(events: &[Event]) -> Tokens {
    events.iter().fold(Tokens::ZERO, |total, e| match e {
        Event::AssistantTurn {
            tokens: Some(t), ..
        }
        | Event::ToolUseStart {
            tokens: Some(t), ..
        }
        | Event::SubagentStart {
            tokens: Some(t), ..
        } => total.saturating_add(*t),
        _ => total,
    })
}

#[test]
fn fold_session_basic_each_field() {
    let (events, translator) = file_events(&fixture_main("session_basic"));
    let mut state = SessionState::default();
    for e in &events {
        state.apply(&Origin::Main, e);
    }
    state.set_unrecognized(&Origin::Main, translator.unrecognized);

    assert_eq!(state.session(), Some(&SessionId::new(SESSION)));
    assert_eq!(state.directory(), Some("/Users/dev/proj-demo"));
    assert_eq!(state.git_branch(), Some("main"));
    assert_eq!(state.model(), Some("claude-opus-5"));
    assert_eq!(state.effort(), Some("high"));
    assert_eq!(state.advisor(), Some("claude-opus-5-5"));
    // `ai-title` on line 14 of `session_basic` is now recognized (20 -> 19).
    assert_eq!(state.unrecognized(), 19);
    assert!(
        !state.turn().open(),
        "the session ended with an end of turn"
    );

    // Sum done by hand, by distinct `message.id` (3 messages, 7 lines):
    //   msg_239c…: in 2  out 645  cache_read 28079  cache_creation 28227
    //   msg_f42d…: in 2  out 149  cache_read 56306  cache_creation 888
    //   msg_5c62…: in 2  out 3990 cache_read 57897  cache_creation 597
    let by_hand = tokens(6, 4_784, 142_282, 29_712);
    assert_eq!(state.tokens(), by_hand);

    // The forbidden error: summing per line inflates the total (here, 13,558 output against 4,784).
    let by_line = sum_per_line(&events);
    assert_eq!(by_line.output, 645 * 2 + 149 * 2 + 3_990 * 3);
    assert_ne!(
        by_line, by_hand,
        "the fixture has a repeated message.id, so the per-line sum differs"
    );
    assert!(by_line.output > 2 * by_hand.output);
}

#[test]
fn fold_session_basic_agent_tokens_also_by_message() {
    let (_sondador, observer) = Observer::start(
        fixture_main("session_basic"),
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    let state = observer.state();
    let agent = Origin::Subagent(AgentId::new("a1b2c3d4e5f607182"));
    // msg_4a62…: out 437, cc 25330; msg_cdd1…: out 1408, cr 25330, cc 5842 (in 2 each).
    assert_eq!(
        state.tokens_for_origin(&agent),
        tokens(4, 1_845, 25_330, 31_172)
    );
    assert_eq!(
        state.tokens_for_origin(&Origin::Main),
        tokens(6, 4_784, 142_282, 29_712)
    );
    assert_eq!(state.tokens(), tokens(10, 6_629, 167_612, 60_884));
    assert_eq!(
        state.model(),
        Some("claude-opus-5"),
        "the session model is the main one's, not the agent's"
    );
}

#[test]
fn fold_same_synthetic_message_across_several_lines_counts_once() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    let line = |s: u32, block: &str| {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-11-20T18:00:{s:02}Z","message":{{"id":"msg_x","model":"m","content":[{block}],"usage":{{"input_tokens":3,"output_tokens":10}}}}}}"#
        ) + "\n"
    };
    // A message that only has tool-use lines: the consumption must not get lost.
    let tool = r#"{"type":"tool_use","id":"toolu_1","name":"Bash","input":{}}"#;
    fs::write(&file, line(1, tool) + &line(2, tool) + &line(3, tool)).unwrap();
    let (events, _) = file_events(&file);
    let mut state = SessionState::default();
    for e in &events {
        state.apply(&Origin::Main, e);
    }
    assert_eq!(state.tokens(), tokens(3, 10, 0, 0));
}

// ------------------------------------------------- Round.restarted

fn start(transcript: &std::path::Path) -> (monitor::polling::Poller, Observer) {
    Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap()
}

type Snapshot = (Tokens, usize, u64, u64, Vec<(DateTime<Utc>, String)>);

fn snapshot(o: &Observer) -> Snapshot {
    let activity = o.state().activity().values().sum();
    let log = o
        .state()
        .log()
        .entries()
        .map(|e| (e.timestamp, e.text.clone()))
        .collect();
    (
        o.state().tokens(),
        o.state().log().len(),
        activity,
        o.state().unrecognized(),
        log,
    )
}

/// The reader redelivers everything when the transcript is replaced; the fold must
/// discard the accumulated total, otherwise tokens, log and activity double.
#[test]
fn restart_replaced_main_does_not_duplicate() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut observer) = start(&transcript);
    let before = snapshot(&observer);
    assert!(before.0.output > 0 && before.1 > 0 && before.2 > 0);

    let content = fs::read_to_string(&transcript).unwrap();
    replace_file(&transcript, &content); // same content, another file
    let round = poller.poll().unwrap();
    assert!(round.restarted, "the reader signals the restart");
    observer.update(round);
    assert_eq!(snapshot(&observer), before, "nothing duplicated");

    // Following rounds with nothing new also change nothing.
    observer.update(poller.poll().unwrap());
    assert_eq!(snapshot(&observer), before);
}

#[test]
fn restart_truncated_main_reflects_only_what_is_left() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut observer) = start(&transcript);
    let complete = snapshot(&observer);

    let content = fs::read_to_string(&transcript).unwrap();
    let half: String = content.lines().take(20).map(|l| format!("{l}\n")).collect();
    // In-place truncation (same inode, smaller size).
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(&transcript)
        .unwrap();
    f.set_len(half.len() as u64).unwrap();
    drop(f);
    let round = poller.poll().unwrap();
    assert!(round.restarted);
    observer.update(round);

    // Independent reference: a new observer over the already truncated file.
    let (_, reference) = start(&transcript);
    assert_eq!(snapshot(&observer), snapshot(&reference));
    assert!(
        observer.state().tokens().output < complete.0.output,
        "the total shrank along with it"
    );
}

#[test]
fn restart_replaced_agent_does_not_duplicate() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut observer) = start(&transcript);
    let before = snapshot(&observer);

    let file = agent_transcript(&transcript, "a1b2c3d4e5f607182");
    let content = fs::read_to_string(&file).unwrap();
    replace_file(&file, &content);
    observer.update(poller.poll().unwrap());
    assert_eq!(
        snapshot(&observer),
        before,
        "the agent's tokens, log and activity do not duplicate"
    );
}

#[test]
fn restart_agent_that_disappears_takes_its_accumulated_total_with_it() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut observer) = start(&transcript);
    let with_agent = observer.state().tokens();
    fs::remove_file(agent_transcript(&transcript, "a1b2c3d4e5f607182")).unwrap();
    observer.update(poller.poll().unwrap());
    assert!(observer.nodes().is_empty());
    assert_eq!(observer.state().tokens(), tokens(6, 4_784, 142_282, 29_712));
    assert!(observer.state().tokens().output < with_agent.output);
}

// ------------------------------------------------------------- 8.4

fn log_of(fixture_name: &str) -> Vec<monitor_domain::LogEntry> {
    let (_, observer) = start(&fixture_main(fixture_name));
    observer.state().log().entries().cloned().collect()
}

#[test]
fn log_session_deep_one_line_and_global_chronological_order() {
    let entries = log_of("session_deep");
    assert!(entries.len() > 10);
    for e in &entries {
        assert!(!e.text.contains('\n') && !e.text.contains('\r'), "{e:?}");
    }
    let keys: Vec<_> = entries.iter().map(|e| (e.timestamp, e.seq)).collect();
    assert!(
        keys.windows(2).all(|w| w[0] <= w[1]),
        "global chronological order"
    );
    // The agents' history enters with the real stamps, from different sources.
    let sources: HashSet<_> = entries.iter().map(|e| e.origin.clone()).collect();
    assert!(sources.contains(&Origin::Main));
    assert_eq!(
        sources
            .iter()
            .filter(|o| matches!(o, Origin::Subagent(_)))
            .count(),
        5
    );
    let first_of_a1 = entries
        .iter()
        .find(|e| e.origin == Origin::Subagent(AgentId::new("a0000000000000001")))
        .expect("entry of agent 1");
    assert_eq!(
        first_of_a1.timestamp.to_rfc3339(),
        "2026-11-10T07:43:03.472+00:00"
    );
}

#[test]
fn log_session_basic_interleaves_main_and_agent() {
    let entries = log_of("session_basic");
    let is_agent = |e: &monitor_domain::LogEntry| matches!(e.origin, Origin::Subagent(_));
    let first = entries.iter().position(is_agent).expect("agent entries");
    let last = entries.iter().rposition(is_agent).expect("agent entries");
    assert!(
        entries[..first].iter().any(|e| !is_agent(e)),
        "main before the agent"
    );
    assert!(
        entries[last..].iter().any(|e| !is_agent(e)),
        "main after the agent"
    );
    assert!(
        entries[first..last].iter().any(|e| !is_agent(e))
            || last - first + 1 == entries.iter().filter(|e| is_agent(e)).count(),
        "the agent appears in the middle of the main one, not appended at the end"
    );
}

#[test]
fn log_huge_agent_prompt_enters_as_a_one_line_summary() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    let body = format!("{}\\n{}", "a".repeat(2_500), "b".repeat(2_500));
    let file = agent_transcript(&transcript, "a0000000000000003");
    let separator = if fs::read_to_string(&file).unwrap().ends_with('\n') {
        ""
    } else {
        "\n"
    };
    append(&file, &format!("{separator}{}\n", prompt_line(&body)));
    let (_, observer) = start(&transcript);
    let omitted: Vec<_> = observer
        .state()
        .log()
        .entries()
        .filter(|e| e.text.contains("omitted"))
        .collect();
    assert_eq!(omitted.len(), 1);
    assert!(omitted[0].text.chars().count() < 200);
    assert!(!omitted[0].text.contains('\n'));
    assert!(
        observer
            .state()
            .log()
            .entries()
            .all(|e| !e.text.contains(&"a".repeat(200)))
    );
}
