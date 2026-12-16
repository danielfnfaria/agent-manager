//! Tasks 9.x: frame rate, observer revision and `draw` policy.
//! Injected clock and fixtures always copied; nothing touches `~/.claude`.

mod common;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use common::*;
use monitor::observer::{Observer, STALENESS_INTERVAL, now};
use monitor::reader::Round;
use monitor::tui::config::{DEFAULT_FRAME_RATE, MAX_FRAME_RATE, MIN_FRAME_RATE, resolve};
use monitor::tui::event_loop::{CycleInput, Decision, Policy, Scheduler, should_draw};
use monitor::tui::frame::Region;
use monitor::tui::layout::{Snapshot, View, group_thousands, layout};
use monitor::tui::theme::Theme;
use monitor_domain::{Counts, Event, MessageId, Tokens};
use std::path::PathBuf;
use std::time::Duration;

// ---------------------------------------------------------------- 9.1

#[test]
fn absent_rate_defaults_to_four_with_no_warning() {
    for text in ["", "theme = \"x\"\n[themes.x]\nopus = \"red\"\n"] {
        let c = resolve(text);
        assert_eq!(c.frame_rate, 4);
        assert_eq!(c.frame_rate, DEFAULT_FRAME_RATE);
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    }
    assert_eq!((MIN_FRAME_RATE, MAX_FRAME_RATE), (1, 30));
}

#[test]
fn valid_rate_different_from_the_default_replaces_the_default() {
    for n in [1u32, 2, 8, 15, 30] {
        let c = resolve(&format!("frame_rate = {n}\n"));
        assert_eq!(c.frame_rate, n);
        assert!(c.warnings.is_empty(), "{n}: {:?}", c.warnings);
        // The scheduler now uses the configured rate, and the default no longer applies.
        let a = Scheduler::new(c.frame_rate);
        assert_eq!(a.rate(), n);
        assert_eq!(
            a.period(),
            Duration::from_nanos(1_000_000_000 / u64::from(n))
        );
    }
    assert_ne!(
        Scheduler::new(8).period(),
        Scheduler::new(DEFAULT_FRAME_RATE).period()
    );
}

#[test]
fn invalid_rate_uses_the_default_with_a_one_line_warning_and_observation_continues() {
    let invalid = [
        ("frame_rate = \"fast\"", "fast"),
        ("frame_rate = 0", "0"),
        ("frame_rate = -2", "-2"),
        ("frame_rate = 2.5", "2.5"),
        ("frame_rate = 500", "500"),
        ("frame_rate = 31", "31"),
        ("frame_rate = true", "true"),
    ];
    for (text, value) in invalid {
        // Observation continues: the theme from the same file is still in effect.
        let c = resolve(&format!(
            "{text}\ntheme = \"p\"\n[themes.p]\nopus = \"red\"\n"
        ));
        assert_eq!(c.frame_rate, 4, "{text}");
        assert_eq!(c.warnings.len(), 1, "{text}: {:?}", c.warnings);
        let warning = &c.warnings[0].message;
        assert!(
            warning.contains("frame_rate") && warning.contains(value),
            "{warning}"
        );
        assert!(
            !warning.contains('\n') && !warning.contains("panicked"),
            "{warning}"
        );
        assert_ne!(
            c.theme,
            Theme::default(),
            "{text}: the theme is still applied"
        );

        // And the warning appears in the interface itself, in a readable single line.
        let i = monitor::tui::layout::Snapshot::clone(&empty_snapshot())
            .with_config_warnings(vec![warning.clone()]);
        let footer = layout(&i, 120, 30).text(Region::Footer);
        assert!(footer.contains("warning: field frame_rate"), "{footer}");
    }
}

#[test]
fn malformed_toml_keeps_the_default_rate_with_no_duplicate_warning() {
    let c = resolve("frame_rate = = 8");
    assert_eq!(c.frame_rate, 4);
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
}

fn empty_snapshot() -> Snapshot {
    common::synthetic::snapshot(&[])
}

// ---------------------------------------------------------------- 9.2

fn instant(s: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2030, 1, 1, 10, 0, 0)
        .single()
        .expect("instant")
        + TimeDelta::seconds(s)
}

fn prompt(s: i64, text: &str) -> Event {
    Event::UserPrompt {
        timestamp: instant(s),
        summary: text.to_owned(),
    }
}

fn round(events: Vec<Event>) -> Round {
    Round {
        events,
        ..Round::default()
    }
}

fn observer_of(fixture_name: &str, cap: usize) -> (TempDir, PathBuf, Observer) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, fixture_name);
    let o = Observer::new(&transcript, STALENESS_INTERVAL, cap);
    (tmp, transcript, o)
}

/// The signature that finding 8 condemned: `(count, last entry)`.
fn old_signature(o: &Observer) -> (usize, Option<(DateTime<Utc>, u64)>) {
    let log = o.state().log();
    (
        log.len(),
        log.entries().last().map(|e| (e.timestamp, e.seq)),
    )
}

fn log_texts(o: &Observer) -> Vec<String> {
    o.state().log().entries().map(|e| e.text.clone()).collect()
}

#[test]
fn out_of_order_insertion_with_full_log_bumps_the_revision_and_requests_a_draw() {
    let (_tmp, _t, mut o) = observer_of("session_no_subagents_dir", 3);
    o.update(round(vec![
        prompt(10, "a"),
        prompt(20, "b"),
        prompt(30, "c"),
    ]));
    let (revision, old, texts) = (o.revision(), old_signature(&o), log_texts(&o));

    // Out of order, with a full log: it goes in the middle and the oldest one drops out.
    o.update(round(vec![prompt(15, "middle")]));
    assert_ne!(log_texts(&o), texts, "the visible content changed");
    // Finding 8: count and last entry stayed **the same**. With that
    // signature the screen would freeze while the data changed.
    assert_eq!(old_signature(&o), old, "the old signature would not see it");
    assert!(o.revision() > revision, "the observer revision goes up");

    // And the policy orders a draw because of it, with no key or tick.
    let mut p = Policy::new(4);
    let cycle = |p: &mut Policy, rev: u64| {
        p.decide(CycleInput {
            now: Duration::ZERO,
            revision: rev,
            time_key: (Counts::default(), false),
            cpu_text: "x",
            resized: false,
            key: false,
        })
    };
    cycle(&mut p, revision);
    assert!(
        !cycle(&mut p, revision).draw,
        "nothing changed: does not draw"
    );
    assert!(cycle(&mut p, o.revision()).draw, "new revision: draws");
}

#[test]
fn empty_round_does_not_move_the_revision() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut o) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        100,
    )
    .expect("observer");
    assert!(o.revision() > 0, "the history load brought things");
    let r = o.revision();
    for _ in 0..3 {
        o.update(poller.poll().expect("poll"));
    }
    assert_eq!(o.revision(), r, "empty round does not move the revision");
}

#[test]
fn data_outside_the_log_bumps_the_observer_revision_and_the_screen_does_not_freeze() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    let (mut poller, mut o) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        3,
    )
    .expect("observer");
    // Full log with recent entries: an old event is discarded right away.
    o.update(round(vec![
        prompt(100, "a"),
        prompt(200, "b"),
        prompt(300, "c"),
    ]));
    let frame = |o: &Observer| {
        let i = Snapshot::from_observer(o, Theme::default(), View::default(), now(), None);
        layout(&i, 120, 30)
    };
    let (obs_rev, log_rev, old) = (o.revision(), o.state().log().revision(), old_signature(&o));
    let before = frame(&o).text(Region::Footer);
    let tokens_before = o.state().tokens();

    // 1) Tokens: old turn (falls out of the full log) that brings token usage.
    o.update(round(vec![Event::AssistantTurn {
        timestamp: instant(-1_000),
        model: Some("claude-opus-5".into()),
        effort: None,
        advisor: None,
        message: Some(MessageId::new("m1")),
        tokens: Some(Tokens {
            input: 1_234,
            output: 0,
            cache_read: 0,
            cache_creation: 0,
        }),
    }]));
    assert_eq!(
        o.state().log().revision(),
        log_rev,
        "the log did not change"
    );
    assert_eq!(old_signature(&o), old);
    assert!(
        o.revision() > obs_rev,
        "tokens changed: the observer revision goes up"
    );
    let after = frame(&o).text(Region::Footer);
    assert_ne!(after, before, "and the frame really is different");
    let total = o.state().tokens();
    let sum = total.input + total.output + total.cache_read + total.cache_creation;
    assert!(
        after.contains(&format!("tokens {}", group_thousands(sum))),
        "{after}"
    );
    assert_eq!(total.input, tokens_before.input + 1_234);

    // 2) Unrecognized lines (the log gains no entry).
    let (rev, log_rev) = (o.revision(), o.state().log().revision());
    append(&transcript, "{\"type\":\"type-nobody-knows\"}\n");
    o.update(poller.poll().expect("poll"));
    assert_eq!(o.state().log().revision(), log_rev);
    assert!(o.revision() > rev, "unrecognized ones changed");

    // 3) Read failure of the main one (file disappears): new warning, log intact.
    let (rev, log_rev) = (o.revision(), o.state().log().revision());
    std::fs::remove_file(&transcript).expect("remove");
    o.update_result(poller.poll());
    assert!(
        o.failures()
            .iter()
            .any(|f| f.starts_with("session unavailable"))
    );
    assert_eq!(o.state().log().revision(), log_rev);
    assert!(o.revision() > rev, "the failure is a displayed change");
    // The same failure in the next round is not a change.
    let rev = o.revision();
    o.update_result(poller.poll());
    assert_eq!(o.revision(), rev);
}

#[test]
fn agent_that_goes_stale_without_any_byte_changes_the_time_key_and_draws() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    let id = "a0000000000000002";
    rewrite_meta(&transcript, id, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    mtime_ago(&agent_transcript(&transcript, id), 2);
    let (mut poller, mut o) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        100,
    )
    .expect("observer");
    let t0 = now();
    let key0 = o.time_key(t0);
    assert!(key0.0.running >= 1, "{key0:?}");
    let revision = o.revision();

    // Time passes without a single new byte: the revision does not go up...
    o.update(poller.poll().expect("poll"));
    assert_eq!(o.revision(), revision);
    let t1 = t0 + TimeDelta::seconds(STALENESS_INTERVAL.num_seconds() + 60);
    // ...but the derived state changed, and the tuple sees it.
    let key1 = o.time_key(t1);
    assert_ne!(key1, key0, "the agent crossed the staleness interval");

    let mut p = Policy::new(4);
    let entry = |key| CycleInput {
        now: Duration::ZERO,
        revision,
        time_key: key,
        cpu_text: "x",
        resized: false,
        key: false,
    };
    p.decide(entry(key0));
    assert!(!p.decide(entry(key0)).draw);
    assert!(p.decide(entry(key1)).draw, "the tuple orders a draw");
}

// ---------------------------------------------------------------- 9.3

fn fixed_entry(now: Duration, busy: bool) -> CycleInput<'static> {
    CycleInput {
        now,
        revision: 7,
        time_key: (Counts::default(), busy),
        cpu_text: "CPU",
        resized: false,
        key: false,
    }
}

/// Runs `seconds` of simulated time in 10 ms steps and returns the decisions.
fn simulate(p: &mut Policy, seconds: u64, busy: bool) -> Vec<Decision> {
    (0..=seconds * 100)
        .map(|k| p.decide(fixed_entry(Duration::from_millis(k * 10), busy)))
        .collect()
}

#[test]
fn busy_animates_at_most_n_frames_per_second() {
    for n in [1u32, 4, 15] {
        let mut p = Policy::new(n);
        let ds = simulate(&mut p, 1, true);
        let animation = ds.iter().filter(|d| d.animation).count();
        println!("9.3 N={n}: {animation} animation draws in 1 s");
        assert!(animation <= n as usize, "N={n}: {animation}");
        assert!(
            animation + 1 >= n as usize,
            "N={n}: really animates ({animation})"
        );
        // Except for the first frame, every draw is an animation one: nothing else changed.
        let draws = ds.iter().filter(|d| d.draw).count();
        assert_eq!(
            draws,
            animation + 1,
            "N={n}: first frame plus the animation"
        );
        // The tick advances with each animation draw.
        assert_eq!(ds.last().expect("decision").tick, animation as u64);
    }
}

#[test]
fn with_a_configured_rate_the_scheduler_uses_the_configured_one() {
    let c = resolve("frame_rate = 8\n");
    let mut p = Policy::new(c.frame_rate);
    assert_eq!(p.scheduler().rate(), 8);
    let ds = simulate(&mut p, 1, true);
    let animation = ds.iter().filter(|d| d.animation).count();
    assert!((7..=8).contains(&animation), "{animation}");
}

#[test]
fn idle_without_event_or_resize_draws_nothing() {
    let mut p = Policy::new(4);
    let ds = simulate(&mut p, 10, false);
    // The first frame is the opening one; after that, zero.
    assert!(ds[0].draw);
    assert_eq!(ds.iter().skip(1).filter(|d| d.draw).count(), 0);
    assert!(
        p.scheduler().deadline(Duration::from_secs(10)).is_none(),
        "no scheduled tick"
    );
}

#[test]
fn change_with_an_idle_session_draws_on_the_next_cycle_without_waiting_for_the_tick() {
    let mut p = Policy::new(1); // the slowest rate: tick only every 1 s
    simulate(&mut p, 5, false);
    let t = Duration::from_secs(5) + Duration::from_millis(200);
    // New event (revision goes up).
    let d = p.decide(CycleInput {
        revision: 8,
        ..fixed_entry(t, false)
    });
    assert!(d.draw && d.changed && !d.animation, "{d:?}");
    // Agent changing state (count changes), still idle.
    let counts = Counts {
        completed: 1,
        ..Counts::default()
    };
    let d = p.decide(CycleInput {
        revision: 8,
        time_key: (counts, false),
        ..fixed_entry(t + Duration::from_millis(200), false)
    });
    assert!(d.draw && d.changed && !d.animation, "{d:?}");
    assert!(Duration::from_millis(200) < Duration::from_secs(1));
}

#[test]
fn resize_key_and_cpu_text_draw_in_the_same_cycle() {
    let mut p = Policy::new(1);
    simulate(&mut p, 2, false);
    let t = Duration::from_secs(2) + Duration::from_millis(10);
    let base = fixed_entry(t, false);
    assert!(!p.decide(base).draw);
    let d = p.decide(CycleInput {
        resized: true,
        ..base
    });
    assert!(d.draw && !d.changed && !d.animation);
    let d = p.decide(CycleInput { key: true, ..base });
    assert!(d.draw && !d.changed && !d.animation);
    let d = p.decide(CycleInput {
        cpu_text: "CPU 2.0%",
        ..base
    });
    assert!(
        d.draw && d.changed && !d.animation,
        "new CPU text counts as a change"
    );
    assert!(
        !p.decide(CycleInput {
            cpu_text: "CPU 2.0%",
            ..base
        })
        .draw
    );
    assert!(should_draw(false, true, false, false));
    assert!(!should_draw(false, false, false, false));
}

#[test]
fn switching_to_busy_starts_the_tick_and_going_back_to_idle_ends_it() {
    let mut p = Policy::new(4);
    let ds = simulate(&mut p, 1, false);
    assert!(ds.iter().all(|d| !d.animation));
    let t0 = Duration::from_secs(1) + Duration::from_millis(10);
    let d = p.decide(fixed_entry(t0, true));
    assert!(d.draw && d.changed, "the change to busy draws immediately");
    assert!(!d.animation);
    let d = p.decide(fixed_entry(t0 + Duration::from_millis(260), true));
    assert!(d.animation && d.tick == 1, "{d:?}");
    p.decide(fixed_entry(t0 + Duration::from_millis(300), false));
    assert!(p.scheduler().deadline(t0).is_none());
}
