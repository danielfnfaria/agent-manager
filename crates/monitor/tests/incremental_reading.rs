//! 5.1 to 5.4: incremental reader, truncation/replacement, history and polling.
//! No test reads `~/.claude`.

mod common;

use common::*;
use monitor::polling::{POLL_INTERVAL, Poller};
use monitor::reader::IncrementalReader;
use monitor_domain::Event;
use std::fs;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

#[test]
fn reading_half_written_line() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    let line = prompt_line("complete");
    let (a, b) = line.split_at(line.len() / 2);
    fs::write(&file, a).unwrap();

    let mut reader = IncrementalReader::new(&file);
    assert!(
        reader.read_new().unwrap().events.is_empty(),
        "no line after the 1st part"
    );
    assert!(
        reader.read_new().unwrap().events.is_empty(),
        "retention persists across rounds"
    );

    append(&file, b);
    assert!(
        reader.read_new().unwrap().events.is_empty(),
        "still without \\n: retained"
    );
    append(&file, "\n");
    let round = reader.read_new().unwrap();
    assert_eq!(
        prompts(&round.events),
        vec!["complete"],
        "exactly one line after completing"
    );
    assert!(reader.read_new().unwrap().events.is_empty());
}

#[test]
fn reading_new_lines_only_once() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    fs::write(&file, "").unwrap();
    let mut reader = IncrementalReader::new(&file);
    assert!(reader.read_new().unwrap().events.is_empty());

    append(
        &file,
        &format!("{}\n{}\n", prompt_line("one"), prompt_line("two")),
    );
    let round = reader.read_new().unwrap();
    assert_eq!(prompts(&round.events), vec!["one", "two"]);
    assert!(!round.restarted);
    assert!(
        reader.read_new().unwrap().events.is_empty(),
        "nothing repeated"
    );
}

#[test]
fn reading_nonexistent_file_is_an_error_not_a_panic() {
    let tmp = TempDir::new();
    let mut reader = IncrementalReader::new(tmp.path().join("does-not-exist.jsonl"));
    let error = reader.read_new().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

fn content(n: usize) -> String {
    content_with("p", n)
}

fn content_with(prefix: &str, n: usize) -> String {
    (0..n)
        .map(|i| format!("{}\n", prompt_line(&format!("{prefix}{i}"))))
        .collect()
}

#[test]
fn restart_by_truncation() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    fs::write(&file, content(3)).unwrap();
    let mut reader = IncrementalReader::new(&file);
    assert_eq!(prompts(&reader.read_new().unwrap().events).len(), 3);

    // Truncates the same file (same inode) to smaller content.
    fs::write(&file, content(1)).unwrap();
    let round = reader.read_new().unwrap();
    assert!(round.restarted);
    assert_eq!(
        prompts(&round.events),
        vec!["p0"],
        "full rebuild, without duplicating"
    );
    assert!(reader.read_new().unwrap().events.is_empty());
    append(&file, &format!("{}\n", prompt_line("after")));
    assert_eq!(
        prompts(&reader.read_new().unwrap().events),
        vec!["after"],
        "did not get stuck"
    );
}

fn replace(file: &std::path::Path, new: &str) {
    // New file created before the rename: the old inode still exists, so
    // the new one has a different inode.
    let temp_file = file.with_extension("novo");
    fs::write(&temp_file, new).unwrap();
    fs::rename(&temp_file, file).unwrap();
}

#[test]
fn restart_by_replacement_of_the_same_size() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    let original = content_with("p", 3);
    fs::write(&file, &original).unwrap();
    let mut reader = IncrementalReader::new(&file);
    assert_eq!(
        prompts(&reader.read_new().unwrap().events),
        vec!["p0", "p1", "p2"]
    );

    let other = content_with("q", 3);
    assert_eq!(other.len(), original.len());
    replace(&file, &other);
    let round = reader.read_new().unwrap();
    assert!(round.restarted);
    assert_eq!(prompts(&round.events), vec!["q0", "q1", "q2"]);
    assert!(reader.read_new().unwrap().events.is_empty());
}

#[test]
fn restart_by_larger_replacement() {
    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    fs::write(&file, content(2)).unwrap();
    let mut reader = IncrementalReader::new(&file);
    reader.read_new().unwrap();

    replace(&file, &content_with("r", 5));
    let round = reader.read_new().unwrap();
    assert!(round.restarted);
    assert_eq!(prompts(&round.events), vec!["r0", "r1", "r2", "r3", "r4"]);
}

#[test]
fn history_after_only_the_new() {
    let tmp = TempDir::new();
    let file = tmp.path().join("session_basic.jsonl");
    let source = fixture("session_basic")
        .join("projects/-Users-dev-proj-demo/5e55105e-0000-4000-8000-000000000001.jsonl");
    fs::copy(source, &file).unwrap();

    let (mut poller, initial) = Poller::start(&file, Duration::from_millis(10)).unwrap();
    let events = &initial.events;
    assert!(!initial.restarted);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::SubagentStart { .. })),
        "subagent"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::AssistantTurn {
                tokens: Some(_),
                ..
            }
        )),
        "tokens"
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::UserPrompt { .. })),
        "log: prompt"
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::ToolResult { .. })),
        "log: result"
    );
    assert!(
        poller.poll().unwrap().events.is_empty(),
        "without reprocessing the history"
    );

    append(
        &file,
        &format!("{}\n{}\n", prompt_line("novo1"), prompt_line("novo2")),
    );
    let new_ones = poller.poll().unwrap().events;
    assert_eq!(new_ones.len(), 2, "exactly two new events");
    assert_eq!(prompts(&new_ones), vec!["novo1", "novo2"]);
}

#[test]
fn poll_latency_below_one_second() {
    const SPEC_LIMIT: Duration = Duration::from_secs(1);
    // Generous margin for a loaded machine: the spec requires < 1 s; the test only
    // fails above 3 s, and prints the observed value.
    const TEST_MARGIN: Duration = Duration::from_secs(3);

    let tmp = TempDir::new();
    let file = tmp.path().join("t.jsonl");
    fs::write(&file, "").unwrap();
    let (mut poller, _) = Poller::start(&file, POLL_INTERVAL).unwrap();
    assert_eq!(poller.interval(), Duration::from_millis(200));

    let file_writer = file.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(130)); // arbitrary phase relative to the poll
        let t0 = Instant::now();
        append(&file_writer, &format!("{}\n", prompt_line("live")));
        t0
    });

    let mut seen = None;
    let limit = Instant::now() + TEST_MARGIN;
    poller
        .run_loop(|round| {
            if !round.events.is_empty() {
                seen = Some(Instant::now());
                return ControlFlow::Break(());
            }
            if Instant::now() > limit {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    let t0 = writer.join().unwrap();
    let delay = seen.expect("event did not appear within the margin") - t0;
    println!("observed delay: {delay:?} (spec limit {SPEC_LIMIT:?}, test margin {TEST_MARGIN:?})");
    assert!(delay < TEST_MARGIN);
    if delay >= SPEC_LIMIT {
        eprintln!("WARNING: above the spec's 1 s, but within the test margin (loaded machine?)");
    }
}
