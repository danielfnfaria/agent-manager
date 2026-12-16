//! Tasks 10.x: CPU meter with injected reader and clock, and the indicator
//! in the title bar. No terminal and no waiting for real time.

mod common;

use common::synthetic;
use monitor::cpu::process_cpu_time;
use monitor::tui::cpu_meter::{LABEL, Meter, SAMPLE_INTERVAL, indicator_text};
use monitor::tui::event_loop::{CycleInput, Policy};
use monitor::tui::frame::Region;
use monitor::tui::layout::layout;
use monitor_domain::Counts;
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::Duration;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Meter whose reader returns, in order, the scripted reads.
fn meter_with(reads: Vec<Option<Duration>>) -> Meter<impl FnMut() -> Option<Duration>> {
    let mut queue: VecDeque<Option<Duration>> = reads.into();
    Meter::new(move || queue.pop_front().flatten(), SAMPLE_INTERVAL)
}

// ---------------------------------------------------------------- 10.1

#[test]
fn fifty_ms_of_cpu_in_one_second_is_five_percent_of_one_core() {
    let mut m = meter_with(vec![Some(ms(100)), Some(ms(150))]);
    assert_eq!(m.sample(s(0)), None, "a single sample measures nothing");
    let v = m.sample(s(1)).expect("value");
    assert!((v - 5.0).abs() < 1e-9, "{v}");
    assert_eq!(m.value(), Some(v));
}

#[test]
fn only_samples_when_the_declared_interval_passes() {
    let reads = Cell::new(0u32);
    let mut m = Meter::new(
        || {
            reads.set(reads.get() + 1);
            Some(ms(u64::from(reads.get()) * 100))
        },
        SAMPLE_INTERVAL,
    );
    assert_eq!(SAMPLE_INTERVAL, s(1));
    m.sample(s(0));
    for t in [100, 400, 999] {
        m.sample(ms(t));
    }
    assert_eq!(reads.get(), 1, "within the interval it does not re-read");
    m.sample(ms(1_000));
    assert_eq!(reads.get(), 2);
}

#[test]
fn failing_reader_is_unknown_never_zero() {
    let mut m = meter_with(vec![None, None, None]);
    for t in 0..3 {
        assert_eq!(m.sample(s(t)), None, "t={t}");
    }
    assert_eq!(indicator_text(m.value()), "cpu unknown");
    assert!(!indicator_text(None).contains("0.0"));
}

#[test]
fn failure_after_a_good_read_becomes_unknown_and_not_the_old_value() {
    let mut m = meter_with(vec![
        Some(ms(0)),
        Some(ms(100)), // 10% in the 1st second
        None,          // failure in the 2nd
        Some(ms(400)), // back: 300 ms in 2 s since the last good read
    ]);
    m.sample(s(0));
    let good = m.sample(s(1)).expect("value");
    assert!((good - 10.0).abs() < 1e-9);
    assert_eq!(m.sample(s(2)), None, "failed: unknown, not the old 10%");
    assert_eq!(m.value(), None);
    let back = m.sample(s(3)).expect("recovered");
    assert!(
        (back - 15.0).abs() < 1e-9,
        "average over the window without a read: {back}"
    );
}

#[test]
fn system_reader_returns_some_and_is_monotonic() {
    let a = process_cpu_time().expect("getrusage responds");
    let b = process_cpu_time().expect("getrusage responds");
    assert!(b >= a);
}

// ---------------------------------------------------------------- 10.2

#[test]
fn compact_text_with_one_decimal_place_as_a_percentage_of_one_core() {
    assert_eq!(indicator_text(Some(5.0)), "cpu 5.0%");
    assert_eq!(indicator_text(Some(12.34)), "cpu 12.3%");
    assert!(indicator_text(Some(1.0)).starts_with(LABEL));
}

fn title_with(cpu: Option<f64>) -> String {
    let mut i = synthetic::snapshot(&[]);
    i.cpu = cpu;
    layout(&i, 120, 30).text(Region::Title)
}

#[test]
fn value_appears_in_the_title_bar_and_updates_on_the_next_sample() {
    let mut m = meter_with(vec![Some(ms(0)), Some(ms(50)), Some(ms(170))]);
    m.sample(s(0));
    assert!(title_with(m.value()).ends_with("cpu unknown"));
    let first = title_with(m.sample(s(1)));
    assert!(first.ends_with("cpu 5.0%"), "{first}");
    let second = title_with(m.sample(s(2)));
    assert!(second.ends_with("cpu 12.0%"), "{second}");
    assert_ne!(first, second);
}

#[test]
fn value_follows_the_load_when_going_from_idle_to_busy_with_many_agents() {
    // Idle and without events: minimal cost. Busy with 36 agents: much larger.
    let mut m = meter_with(vec![Some(ms(0)), Some(ms(2)), Some(ms(122))]);
    m.sample(s(0));
    let idle = m.sample(s(1));
    let busy = m.sample(s(2));
    let mut i = synthetic::snapshot(&synthetic::fan(4, 8));
    assert_eq!(i.counts.running, 36);
    i.cpu = idle;
    let before = layout(&i, 160, 60).text(Region::Title);
    i.cpu = busy;
    let after = layout(&i, 160, 60).text(Region::Title);
    assert!(before.contains("0.2%"), "{before}");
    assert!(after.contains("12.0%"), "{after}");
}

#[test]
fn it_is_not_progress_no_node_shows_the_value_and_there_is_no_bar_next_to_it() {
    let mut i = synthetic::snapshot(&synthetic::fan(2, 3));
    i.cpu = Some(37.5);
    let q = layout(&i, 160, 50);
    let title = q.text(Region::Title);
    assert!(title.contains("cpu 37.5%"), "{title}");
    // Nothing outside the title bar shows the value, the label or a percentage.
    for r in [Region::Graph, Region::Log, Region::Legend] {
        let t = q.text(r);
        assert!(
            !t.contains("37.5") && !t.contains("cpu") && !t.contains('%'),
            "{r:?}: {t}"
        );
    }
    // And no bar or meter character in the title bar.
    for c in ['█', '▓', '▒', '░', '▌', '▮', '▯', '▮', '▯', '[', ']'] {
        assert!(!title.contains(c), "{c:?} in the title bar: {title}");
    }
}

#[test]
fn unavailable_measurement_shows_unknown_and_the_rest_keeps_updating() {
    let mut i = synthetic::snapshot(&[]);
    i.cpu = None;
    let a = layout(&i, 120, 30);
    assert!(a.text(Region::Title).ends_with("cpu unknown"));
    i.tokens.input = 4_321;
    let b = layout(&i, 120, 30);
    assert!(b.text(Region::Title).ends_with("cpu unknown"));
    assert!(b.text(Region::Footer).contains("tokens 4,321"));
    assert_ne!(a.text(Region::Footer), b.text(Region::Footer));
}

#[test]
fn the_indicator_survives_the_cut_of_the_narrow_title_bar() {
    for wide in [60u16, 70, 90] {
        let mut i = synthetic::snapshot(&[]);
        i.cpu = Some(5.0);
        i.session.directory = Some("/Users/someone/a/very/long/directory/path/project".into());
        let t = layout(&i, wide, 20).text(Region::Title);
        assert!(t.ends_with("cpu 5.0%"), "{wide}: {t}");
        assert!(monitor::tui::frame::width_by_grapheme(&t) <= wide as usize);
    }
}

#[test]
fn redraws_only_when_the_displayed_text_changes() {
    let mut p = Policy::new(4);
    let cycle = |p: &mut Policy, t: &str, ms_: u64| {
        p.decide(CycleInput {
            now: ms(ms_),
            revision: 1,
            time_key: (Counts::default(), false),
            cpu_text: t,
            resized: false,
            key: false,
        })
    };
    let a = indicator_text(Some(5.04));
    let b = indicator_text(Some(5.01)); // same decimal place: same text
    let c = indicator_text(Some(5.2));
    assert_eq!(a, b);
    assert!(cycle(&mut p, &a, 0).draw);
    assert!(!cycle(&mut p, &b, 1_000).draw, "same text: no draw");
    assert!(cycle(&mut p, &c, 2_000).draw, "new text: draw");
}

// ---------------------------------------------------------------- 18.7

#[test]
fn compact_indicator_exact_text_available_and_unavailable_and_fits_in_80_columns() {
    assert_eq!(indicator_text(Some(0.4)), "cpu 0.4%");
    assert_eq!(indicator_text(None), "cpu unknown");
    for (cpu, end) in [(Some(0.4), "cpu 0.4%"), (None, "cpu unknown")] {
        let mut i = synthetic::snapshot(&[]);
        i.cpu = cpu;
        i.session.directory = Some("/Users/someone/a/very/long/directory/path/project".into());
        i.session.git_branch = Some("feature/a-branch-with-a-long-name".into());
        i.session.version = Some("2.1.329".into());
        let title = layout(&i, 80, 24).text(Region::Title);
        assert!(title.ends_with(end), "{title}");
        assert!(
            monitor::tui::frame::width_by_grapheme(&title) <= 80,
            "{title}"
        );
        assert!(
            !title.contains("core") && !title.contains("observer"),
            "{title}"
        );
    }
}

#[test]
fn cpu_is_the_last_field_to_drop_and_no_label_is_left_orphaned_from_20_to_100_columns() {
    let mut i = synthetic::snapshot(&[]);
    i.cpu = Some(0.4);
    i.session.directory = Some("/Users/someone/a/very/long/directory/path/project".into());
    i.session.git_branch = Some("feature/a-branch-with-a-long-name".into());
    i.session.version = Some("2.1.329".into());
    for wide in 20u16..=100 {
        let t = layout(&i, wide, 20).text(Region::Title);
        assert!(t.contains("cpu 0.4%"), "{wide}: cpu vanished: {t}");
        assert!(
            monitor::tui::frame::width_by_grapheme(&t) <= wide as usize,
            "{wide}: {t}"
        );
        for label in ["cwd", "branch", "Claude Code"] {
            if let Some(pos) = t.find(label) {
                let rest = t[pos + label.len()..].trim_start();
                assert!(
                    !rest.is_empty() && !rest.starts_with("cpu") && !rest.starts_with("cp"),
                    "{wide}: orphaned label `{label}`: {t}"
                );
            }
        }
    }
}

#[test]
fn cwd_cut_from_the_left_does_not_split_an_emoji_cluster() {
    let mut i = synthetic::snapshot(&[]);
    i.cpu = Some(0.4);
    i.session.directory = Some("/p/👨\u{200d}👩\u{200d}👧/👍🏽/proj".into());
    for wide in 20u16..=70 {
        let t = layout(&i, wide, 20).text(Region::Title);
        assert!(
            monitor::tui::frame::width_by_grapheme(&t) <= wide as usize,
            "{wide}: {t}"
        );
        // A split cluster would leave a ZWJ or skin tone loose at the start of a snippet.
        for loose in ["\u{200d}👩", "\u{200d}👧", "\u{1F3FD}"] {
            if let Some(p) = t.find(loose) {
                let before = &t[..p];
                assert!(
                    before.ends_with('👨')
                        || before.ends_with("\u{200d}👩")
                        || before.ends_with('👍'),
                    "{wide}: split cluster: {t}"
                );
            }
        }
    }
}
