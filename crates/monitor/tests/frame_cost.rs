//! 15.4: cost of the width measurement (D5), of the layout and of the log `clone`, per
//! frame, over the load fixture (36 subagents, 1,000-entry log).
//!
//! It does not assert fine performance (the machine varies): it asserts what is structural
//! (ASCII does not take the expensive path; emoji/CJK does, and far below
//! Python) and prints the numbers for the report. Run with
//! `cargo test -p app --release --test frame_cost -- --nocapture`.

mod common;

use common::load::{self, AGENTS};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::draw::draw;
use monitor::tui::frame::{reset_slow_path_counter, strings_on_slow_path};
use monitor::tui::layout::{Snapshot, View, layout};
use monitor::tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::hint::black_box;
use std::time::{Duration, Instant};

/// Python: 191,325 width measurement calls over 5 s of observation.
const PYTHON_IN_5_S: u64 = 191_325;
/// Frames in 5 s at the default rate of 4 frames/s.
const FRAMES_IN_5_S: u32 = 20;

fn observer(emoji_and_cjk: bool) -> (TempDir, Observer) {
    let tmp = TempDir::new();
    let transcript = load::generate(&tmp.path().join("claude"));
    if emoji_and_cjk {
        // Log text with CJK and emoji: it is what the panel measures in the summary column.
        let body = std::fs::read_to_string(&transcript).expect("ler principal");
        std::fs::write(
            &transcript,
            body.replace("answer ", "日本語のタスク 😀 answer ")
                .replace("question ", "日本語の質問 😀 question "),
        )
        .expect("write main");
    }
    let (_, o) = Observer::start(
        &transcript,
        Duration::from_millis(200),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    (tmp, o)
}

fn snapshot(o: &Observer) -> Snapshot {
    Snapshot::from_observer(o, Theme::default(), View::default(), now(), Some(0.5))
}

/// A complete frame as the loop does it: snapshot, layout and `draw`.
fn frame(o: &Observer, terminal: &mut Terminal<TestBackend>, tick: u64) {
    let i = snapshot(o).with_tick(tick);
    terminal
        .draw(|f| {
            let a = f.area();
            draw(f, &layout(&i, a.width, a.height));
        })
        .expect("draw");
}

fn strings_per_second(emoji_and_cjk: bool) -> (u64, f64) {
    let (_tmp, o) = observer(emoji_and_cjk);
    assert_eq!(o.nodes().len(), AGENTS);
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
    reset_slow_path_counter();
    for t in 0..FRAMES_IN_5_S {
        frame(&o, &mut terminal, u64::from(t));
    }
    let n = strings_on_slow_path();
    (n, n as f64 / 5.0)
}

#[test]
fn width_measurement_in_ascii_and_in_emoji_cjk_against_python() {
    let (ascii, ascii_s) = strings_per_second(false);
    let (cjk, cjk_s) = strings_per_second(true);
    println!(
        "15.4 strings on the expensive path in 5 s (20 frames): ASCII (load as generated; residue = session actor) {ascii} ({ascii_s:.0}/s); emoji/CJK {cjk} ({cjk_s:.0}/s); Python {PYTHON_IN_5_S} (~{}/s)",
        PYTHON_IN_5_S / 5
    );
    // The ASCII residue is the session actor of the main-session entries:
    // one word per visible log line, not the content.
    assert!(
        ascii < cjk,
        "emoji/CJK pays more, proportional to the content"
    );
    assert!(ascii / 5 < PYTHON_IN_5_S / 100, "negligible ASCII residue");
    assert!(cjk < PYTHON_IN_5_S, "well below Python");
}

#[test]
fn cost_per_frame_separates_snapshot_log_clone_layout_and_draw() {
    let (_tmp, o) = observer(false);
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
    let i = snapshot(&o);
    assert_eq!(i.log_entries.len(), DEFAULT_LOG_CAP);
    const N: u32 = 2_000;
    let measure = |f: &mut dyn FnMut()| {
        let t = Instant::now();
        for _ in 0..N {
            f();
        }
        t.elapsed().as_secs_f64() * 1e6 / f64::from(N)
    };
    let log_clone = measure(&mut || {
        black_box(i.log_entries.clone());
    });
    let whole_snapshot = measure(&mut || {
        black_box(snapshot(&o));
    });
    let tree = measure(&mut || {
        black_box(o.tree(now()));
    });
    let layout_only = measure(&mut || {
        black_box(layout(&i, 120, 40));
    });
    let q = layout(&i, 120, 40);
    let draw_only = measure(&mut || {
        terminal.draw(|f| draw(f, &q)).expect("draw");
    });
    let complete = measure(&mut || frame(&o, &mut terminal, 0));
    println!(
        "15.4 µs per frame (36 agents, log of {}, 120x40, TestBackend): log clone {log_clone:.1}; whole snapshot {whole_snapshot:.1} (tree {tree:.1}); layout {layout_only:.1}; draw {draw_only:.1}; complete frame {complete:.1}",
        i.log_entries.len()
    );
    assert!(complete > 0.0);
}
