//! Tasks 11.x (small terminal and resizing) and 12.x (visible errors
//! without hanging). `TestBackend`, injected clock and fixtures always copied.

mod common;

use common::synthetic::{self, fan};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::polling::Poller;
use monitor::tui::cpu_meter::indicator_text;
use monitor::tui::draw::draw;
use monitor::tui::event_loop::{CycleInput, Policy};
use monitor::tui::frame::{Frame, Region};
use monitor::tui::layout::{LOG_FLOOR, Snapshot, View, layout};
use monitor::tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const REGIONS: [Region; 5] = [
    Region::Title,
    Region::Legend,
    Region::Graph,
    Region::Log,
    Region::Footer,
];

fn present(q: &Frame) -> Vec<Region> {
    q.blocks
        .iter()
        .filter(|b| b.area.height > 0 && b.area.width > 0)
        .map(|b| b.region)
        .collect()
}

fn height_of(q: &Frame, r: Region) -> u16 {
    q.block(r).map_or(0, |b| b.area.height)
}

// ---------------------------------------------------------------- 11.1

#[test]
fn size_table_says_which_regions_survive_and_the_root_always_appears() {
    use Region::*;
    let i = synthetic::snapshot(&fan(4, 8));
    let table: [(u16, u16, &[Region]); 9] = [
        (120, 40, &[Title, Legend, Graph, Log, Footer]),
        (80, 24, &[Title, Legend, Graph, Log, Footer]),
        (60, 12, &[Title, Legend, Graph, Log, Footer]),
        (40, 8, &[Title, Legend, Graph, Log, Footer]),
        (40, 7, &[Title, Graph, Log, Footer]),
        (20, 5, &[Title, Graph, Log, Footer]),
        (10, 3, &[Title, Graph, Footer]),
        (1, 1, &[Graph]),
        (0, 0, &[]),
    ];
    for (l, a, expected_ones) in table {
        let q = layout(&i, l, a);
        assert_eq!(present(&q), expected_ones, "{l}x{a}");
        let sum: u16 = q.blocks.iter().map(|b| b.area.height).sum();
        let outline = 2 * u16::from(q.outline.is_some());
        assert_eq!(
            sum,
            a - outline,
            "{l}x{a}: the heights add up to the screen interior"
        );
        if l > 0 && a > 0 {
            // The tree is never hidden by height: the root is there and has text.
            assert!(q.graph.root.is_some(), "{l}x{a}: no root");
            let graph = q.text(Graph);
            assert!(
                graph.chars().any(|c| !c.is_whitespace()),
                "{l}x{a}: {graph:?}"
            );
        }
        println!("11.1 {l}x{a}: {:?}", present(&q));
    }
}

#[test]
fn the_reduction_follows_the_order_legend_log_and_finally_title_and_footer() {
    let i = synthetic::snapshot(&fan(4, 8));
    let mut seen: Vec<Vec<Region>> = Vec::new();
    for height in (1..=40u16).rev() {
        let q = layout(&i, 100, height);
        let (legend_h, log) = (height_of(&q, Region::Legend), height_of(&q, Region::Log));
        let (title, footer_h, graph) = (
            height_of(&q, Region::Title),
            height_of(&q, Region::Footer),
            height_of(&q, Region::Graph),
        );
        assert!(graph >= 1, "height {height}: the tree never disappears");
        // The legend only exists with the log at the floor (it drops first)...
        if legend_h > 0 {
            assert!(
                log >= LOG_FLOOR,
                "height {height}: legend with log of {log}"
            );
        }
        // ...the log only goes below the floor when the tree is already at the minimum...
        if log < LOG_FLOOR {
            assert_eq!(
                graph, 1,
                "height {height}: log of {log} and tree of {graph}"
            );
        }
        // ...and title and footer are the last to lose lines.
        if log > 0 || legend_h > 0 {
            assert!(
                title >= 1 && footer_h >= 1,
                "height {height}: {title} {footer_h}"
            );
        }
        if seen.last() != Some(&present(&q)) {
            seen.push(present(&q));
        }
    }
    // As the height falls, regions are only lost, never gained.
    for pair in seen.windows(2) {
        assert!(pair[1].iter().all(|r| pair[0].contains(r)), "{pair:?}");
    }
    println!("11.1 sequence of regions as the height falls: {seen:?}");
    // The legend is the first to go, and the last thing left is the tree.
    assert_eq!(seen[0], REGIONS);
    assert_eq!(
        seen[1],
        [Region::Title, Region::Graph, Region::Log, Region::Footer]
    );
    assert_eq!(seen.last().expect("last"), &[Region::Graph]);
}

#[test]
fn tree_has_priority_over_the_log_which_shrinks_down_to_the_floor() {
    let i = synthetic::snapshot(&fan(4, 8));
    let q = layout(&i, 80, 24);
    assert_eq!(height_of(&q, Region::Log), LOG_FLOOR);
    assert_eq!(height_of(&q, Region::Graph), 24 - 2 - 1 - 1 - 1 - LOG_FLOOR);
    // Even so it is the one that degrades (mark/hidden), and the warning says how many.
    assert!(q.graph.stage > monitor::tui::graph::Stage::Full || q.graph.hidden > 0);
}

#[test]
fn sweep_of_small_sizes_never_panics() {
    let empty = synthetic::snapshot(&[]);
    let full = synthetic::snapshot(&fan(3, 4));
    let mut with_failure = synthetic::snapshot(&fan(2, 2));
    with_failure.warnings = vec!["session unavailable: x.jsonl (file not found)".into()];
    with_failure.config_warnings = vec!["unknown field: x".into()];
    for i in [&empty, &full, &with_failure] {
        for l in 0..=16u16 {
            for a in 0..=16u16 {
                let q = layout(i, l, a);
                assert_eq!((q.width, q.height), (l, a));
                let sum: u16 = q.blocks.iter().map(|b| b.area.height).sum();
                assert_eq!(sum, a - 2 * u16::from(q.outline.is_some()), "{l}x{a}");
                for b in &q.blocks {
                    assert!(
                        b.lines.len() <= b.area.height as usize,
                        "{l}x{a} {:?}",
                        b.region
                    );
                }
                // And drawing into the buffer does not panic either.
                let mut t = Terminal::new(TestBackend::new(l, a)).expect("terminal");
                t.draw(|f| draw(f, &q)).expect("draw");
            }
        }
    }
}

// ---------------------------------------------------------------- 11.2

const A: [&str; 5] = [
    "a0000000000000001",
    "a0000000000000002",
    "a0000000000000003",
    "a0000000000000004",
    "a0000000000000005",
];

fn deep_active() -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    for id in A {
        rewrite_meta(&transcript, id, |m| {
            m.as_object_mut().expect("object").remove("finished");
        });
        cool_agent(&transcript, id);
        mtime_ago(&agent_transcript(&transcript, id), 2);
    }
    mtime_ago(&transcript, 2);
    (tmp, transcript)
}

fn start(transcript: &Path) -> (Poller, Observer) {
    Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer")
}

fn snapshot(o: &Observer) -> Snapshot {
    Snapshot::from_observer(o, Theme::default(), View::default(), now(), None)
}

fn buffer_text(t: &Terminal<TestBackend>) -> String {
    let b = t.backend().buffer();
    let width = b.area.width as usize;
    b.content()
        .chunks(width.max(1))
        .map(|line| line.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn resizing_does_not_lose_state_and_draws_once_per_event() {
    let (_tmp, transcript) = deep_active();
    // Idle session (main one stopped for a long time) with five running agents:
    // the agents work, so the animation runs; outside the opening, every
    // draw without resizing has to be an animation tick.
    mtime_ago(&transcript, 9_000);
    let (_s, o) = start(&transcript);
    let i = snapshot(&o);
    assert_eq!(i.counts.running, 5);
    assert!(!o.busy(now()), "the test wants the session idle");

    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
    let mut policy = Policy::new(4);
    let (mut draws, mut by_resize, mut by_animation) = (0u32, 0u32, 0u32);
    let mut frames: Vec<(u16, u16, Frame, String)> = Vec::new();
    let cpu_text = indicator_text(None);

    // One loop cycle: decides by the policy and only then draws.
    let mut cycle =
        |terminal: &mut Terminal<TestBackend>, policy: &mut Policy, t_ms: u64, resized: bool| {
            let d = policy.decide(CycleInput {
                now: Duration::from_millis(t_ms),
                revision: o.revision(),
                time_key: o.time_key(now()),
                cpu_text: &cpu_text,
                resized,
                key: false,
            });
            if d.draw {
                let area = terminal.size().expect("size");
                let q = layout(&i, area.width, area.height);
                terminal.draw(|f| draw(f, &q)).expect("draw");
                draws += 1;
                if resized {
                    by_resize += 1;
                } else if draws > 1 {
                    assert!(
                        d.animation,
                        "a draw without an event can only come from the animation tick"
                    );
                    by_animation += 1;
                }
                frames.push((area.width, area.height, q, buffer_text(terminal)));
            }
        };

    let mut t = 0;
    cycle(&mut terminal, &mut policy, t, false); // opening
    for (l, a) in [(60u16, 20u16), (40, 10), (120, 40)] {
        // Cycles with nothing to do between the events: no draw.
        for _ in 0..5 {
            t += 200;
            cycle(&mut terminal, &mut policy, t, false);
        }
        terminal.backend_mut().resize(l, a);
        t += 200;
        cycle(&mut terminal, &mut policy, t, true);
    }
    assert_eq!(by_resize, 3, "one draw per resize event");
    assert_eq!(
        draws,
        1 + 3 + by_animation,
        "opening, one per event and the animation ticks, and no more"
    );
    // The window is 3.6 s at 4 frames/s (250 ms period) and the instants of the
    // cycles are from the virtual clock (0, 200, 400 … 3600 ms), so the count is
    // exact, not a cap: 14 ticks expire in that window and 2 of them fall in the same
    // cycle as a resize (2400 and 3600 ms), which counts as `by_resize`.
    assert_eq!(by_animation, 12, "{by_animation} ticks in 3.6 s");
    let sizes: Vec<(u16, u16)> = frames
        .iter()
        .filter(|q| q.2.width > 0)
        .map(|q| (q.0, q.1))
        .collect();
    assert!(sizes.contains(&(60, 20)) && sizes.contains(&(40, 10)));
    println!("11.2 {draws} draws, {by_resize} by resize");

    // Intact state: the snapshot is the same in every frame and the
    // observer was not touched by the resizing.
    let i2 = snapshot(&o);
    assert_eq!(
        i2.log_entries, i.log_entries,
        "the log has the same entries"
    );
    assert_eq!(i2.session, i.session, "the session state is identical");
    assert_eq!(i2.counts, i.counts);

    // The tree is rebuilt at the new width: it fits at each width and changes with it.
    for (l, _a, q, _) in &frames {
        for no in &q.graph.nodes {
            assert!(no.area.x + no.area.width <= *l, "{l}: node off the screen");
        }
    }
    let first = frames
        .iter()
        .find(|q| (q.0, q.1) == (120, 40))
        .expect("120x40");
    let small = frames
        .iter()
        .find(|q| (q.0, q.1) == (40, 10))
        .expect("40x10");
    assert_ne!(
        (first.2.graph.node_width, first.2.graph.stage),
        (small.2.graph.node_width, small.2.graph.stage),
        "the tree was rebuilt at the new width"
    );

    // Same snapshot and same area, always the same frame; and back at
    // 120x40 the drawing is the initial one, cell by cell.
    for (l, a, q, _) in &frames {
        assert_eq!(&layout(&i, *l, *a), q, "{l}x{a}");
    }
    let (start, end) = (&frames[0], frames.last().expect("last"));
    assert_eq!((end.0, end.1), (120, 40));
    // (The tick may have advanced between the first and the last: compared without animation.)
    assert_eq!(layout(&i, 120, 40).total_text(), start.2.total_text());
}

// ---------------------------------------------------------------- 12

fn session_copy(name: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, name);
    (tmp, transcript)
}

fn drawn(i: &Snapshot, l: u16, a: u16) -> (Frame, String) {
    let q = layout(i, l, a);
    let mut t = Terminal::new(TestBackend::new(l, a)).expect("terminal");
    t.draw(|f| draw(f, &q)).expect("draw");
    let text = buffer_text(&t);
    (q, text)
}

fn without_tracking(text: &str) {
    for forbidden in [
        "panicked at",
        "RUST_BACKTRACE",
        "stack backtrace",
        "thread '",
    ] {
        assert!(
            !text.contains(forbidden),
            "{forbidden:?} on the screen:\n{text}"
        );
    }
}

#[test]
fn observed_file_that_disappears_keeps_the_last_state_and_warns_in_one_line() {
    let (_tmp, transcript) = session_copy("session_basic");
    let (mut poller, mut o) = start(&transcript);
    let before = snapshot(&o);
    assert!(!before.log_entries.is_empty());
    assert!(o.failures().is_empty());
    let (q_before, _) = drawn(&before, 120, 40);
    assert!(
        !q_before
            .text(Region::Footer)
            .contains("session unavailable")
    );

    std::fs::remove_file(&transcript).expect("remove the transcript");
    // `update_result` accepts the `Err` as a state: no panic, no `Err`.
    o.update_result(poller.poll());
    assert!(
        o.failures()
            .iter()
            .any(|f| f.starts_with("session unavailable"))
    );

    let after = snapshot(&o);
    let (q, text) = drawn(&after, 120, 40);
    let footer = q.text(Region::Footer);
    assert!(footer.contains("session unavailable: "), "{footer}");
    assert!(footer.contains("file not found"), "{footer}");
    assert_eq!(
        footer
            .lines()
            .filter(|l| l.contains("session unavailable"))
            .count(),
        1,
        "a single line"
    );
    without_tracking(&text);
    // The same log and the same tree as before.
    assert_eq!(after.log_entries, before.log_entries);
    assert_eq!(after.counts, before.counts);
    assert_eq!(
        after
            .tree
            .agents()
            .map(|a| a.id.clone())
            .collect::<Vec<_>>(),
        before
            .tree
            .agents()
            .map(|a| a.id.clone())
            .collect::<Vec<_>>()
    );
    // The failure line took one from the log: what is left is the end of what there was.
    // Only the entries: without the ruler at the top and without the scrollbar column,
    // which moves with the window (they have their own tests).
    let entries = |q: &monitor::tui::frame::Frame| -> String {
        q.block(Region::Log)
            .expect("log")
            .lines
            .iter()
            .filter(|l| !l.starts_with('┈'))
            .map(|l| l.trim_end_matches(['▓', '░', ' ']))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // The first line of the window is never a continuation: when losing a line at the top,
    // the new first one may gain time and actor. That is why the comparison starts at the
    // second line of the current window.
    let (log_before, log_after) = (entries(&q_before), entries(&q));
    let log_after = log_after
        .split_once('\n')
        .map_or(String::new(), |(_, rest)| rest.to_owned());
    assert!(
        log_before.ends_with(&log_after),
        "the displayed log is the same, without the top line:\n{log_after}"
    );
    assert_eq!(after.tokens, before.tokens);

    // Still responding: a key draws immediately, and the following cycles
    // (still without a file) continue without panic or new failures.
    let mut p = Policy::new(4);
    let entry = |key| CycleInput {
        now: Duration::from_secs(1),
        revision: o.revision(),
        time_key: o.time_key(now()),
        cpu_text: "x",
        resized: false,
        key,
    };
    p.decide(entry(false));
    assert!(p.decide(entry(true)).draw, "the key is still obeyed");
    let rev = o.revision();
    for _ in 0..3 {
        o.update_result(poller.poll());
    }
    assert_eq!(o.revision(), rev, "the same failure is not a new change");

    // The file comes back: observation recovers and the warning goes away.
    std::fs::write(&transcript, new_prompt("back")).expect("recreate");
    o.update_result(poller.poll());
    assert!(o.failures().is_empty(), "{:?}", o.failures());
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    assert!(!q.text(Region::Footer).contains("session unavailable"));
}

#[test]
fn unrecognized_and_malformed_lines_become_a_counter_in_the_status_bar() {
    // session_unknown_type: only unknown types.
    let (_tmp, transcript) = session_copy("session_unknown_type");
    let (mut poller, mut o) = start(&transcript);
    let expected = o.state().unrecognized();
    assert!(expected > 0);
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    let status = q.text(Region::Footer);
    assert!(
        status.contains(&format!("unrecognized lines {expected}")),
        "{status}"
    );
    // The counter survives the cut on a narrow screen (it is the body that shortens).
    let (q80, _) = drawn(&snapshot(&o), 80, 30);
    assert!(
        q80.text(Region::Footer)
            .contains(&format!("unrecognized lines {expected}")),
        "{}",
        q80.text(Region::Footer)
    );

    // A valid line arrives later: log and tree of the same frame continue.
    let entries = snapshot(&o).log_entries.len();
    append(&transcript, &new_prompt("after the bad ones"));
    o.update_result(poller.poll());
    let i = snapshot(&o);
    assert_eq!(i.log_entries.len(), entries + 1);
    let (q, _) = drawn(&i, 120, 40);
    assert!(
        q.text(Region::Log).contains("after the bad ones"),
        "{}",
        q.text(Region::Log)
    );
    // And one more unknown one raises the counter without stopping anything.
    append(&transcript, "{\"type\":\"tipo-novo-qualquer\"}\n");
    o.update_result(poller.poll());
    assert_eq!(o.state().unrecognized(), expected + 1);
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    assert!(
        q.text(Region::Footer)
            .contains(&format!("unrecognized lines {}", expected + 1))
    );

    // session_invalid_json: one malformed line.
    let (_tmp, transcript) = session_copy("session_invalid_json");
    let (mut poller, mut o) = start(&transcript);
    let malformed = o.malformed();
    assert!(malformed >= 1);
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    assert!(
        q.text(Region::Footer)
            .contains(&format!("malformed {malformed}")),
        "{}",
        q.text(Region::Footer)
    );
    append(&transcript, &new_prompt("valid after the garbage"));
    o.update_result(poller.poll());
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    assert!(q.text(Region::Log).contains("valid after the garbage"));
    assert!(
        q.text(Region::Footer)
            .contains(&format!("malformed {malformed}")),
        "the counter does not reset"
    );
}

/// Valid prompt with a stamp **later** than the fixtures', so it stays at the end of the log.
fn new_prompt(text: &str) -> String {
    format!(
        "{}\n",
        prompt_line(text).replace("2026-11-20T18:44:32.754Z", "2030-01-01T00:00:00.000Z")
    )
}

fn is_root() -> bool {
    // SAFETY: `geteuid` has no preconditions or side effects.
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn transcript_without_permission_becomes_a_status_line_and_no_tracking() {
    use std::os::unix::fs::PermissionsExt;
    if is_root() {
        println!("12.3 skipped: root ignores chmod 000");
        return;
    }
    let (_tmp, transcript) = session_copy("session_basic");
    let (mut poller, mut o) = start(&transcript);
    let before = snapshot(&o);

    // There is new data to read (the `stat` shortcut does not hide the failure), but the
    // file loses permission in the middle of the observation.
    append(&transcript, &new_prompt("novo"));
    std::fs::set_permissions(&transcript, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    o.update_result(poller.poll());
    let i = snapshot(&o);
    let (q, text) = drawn(&i, 120, 40);
    let footer = q.text(Region::Footer);
    assert!(
        footer.contains("session unavailable: ") && footer.contains("no read permission"),
        "{footer}"
    );
    without_tracking(&text);
    assert_eq!(i.log_entries, before.log_entries, "last state preserved");

    // Any intermittent error also becomes a line, never an `Err` that ends things.
    o.update_result(Err(io::Error::other("disk busy\nwith line break")));
    let (q, text) = drawn(&snapshot(&o), 120, 40);
    let line = q
        .text(Region::Footer)
        .lines()
        .find(|l| l.contains("session unavailable"))
        .map(str::to_owned)
        .expect("failure line");
    assert!(line.contains("disk busy"), "{line}");
    without_tracking(&text);

    // Permission restored: the interface responds again and brings the new data.
    std::fs::set_permissions(&transcript, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    o.update_result(poller.poll());
    assert!(o.failures().is_empty(), "{:?}", o.failures());
    let (q, _) = drawn(&snapshot(&o), 120, 40);
    assert!(
        q.text(Region::Log).contains("novo"),
        "{}",
        q.text(Region::Log)
    );
    assert!(!q.text(Region::Footer).contains("session unavailable"));
}

#[test]
fn several_failures_become_one_line_with_a_counter_and_the_squeezed_footer_still_shows_the_failure()
{
    let mut i = synthetic::snapshot(&fan(1, 1));
    i.warnings = vec![
        "session unavailable: a.jsonl (file not found)".into(),
        "b.jsonl: Permission denied".into(),
        "c.jsonl: x".into(),
    ];
    let q = layout(&i, 100, 30);
    let r = q.text(Region::Footer);
    assert!(
        r.contains("session unavailable: a.jsonl") && r.contains("(+2 failures)"),
        "{r}"
    );
    // Two-line footer: the ruler goes away, the failure and the status remain.
    let q = layout(&i, 100, 4);
    let lines = &q.block(Region::Footer).expect("footer").lines;
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("session unavailable"), "{lines:?}");
    assert!(lines[1].starts_with("active"), "{lines:?}");
}
