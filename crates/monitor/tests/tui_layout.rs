//! Tasks 1.4 and 2.x: snapshot and pure layout, without a terminal and without touching
//! `~/.claude` (fixtures copied to a temporary directory).

mod common;

use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::frame::{
    Frame, Region, abbreviate, reset_slow_path_counter, strings_on_slow_path, width,
    width_by_grapheme,
};
use monitor::tui::layout::{LOG_FLOOR, Snapshot, View, layout};
use monitor::tui::theme::Theme;
use proptest::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEEP_AGENTS: [&str; 5] = [
    "a0000000000000001",
    "a0000000000000002",
    "a0000000000000003",
    "a0000000000000004",
    "a0000000000000005",
];

const REGIONS: [Region; 5] = [
    Region::Title,
    Region::Legend,
    Region::Graph,
    Region::Log,
    Region::Footer,
];

fn session_copy(name: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, name);
    (tmp, transcript)
}

fn enable(transcript: &Path, id: &str) {
    rewrite_meta(transcript, id, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    cool_agent(transcript, id);
    mtime_ago(&agent_transcript(transcript, id), 2);
}

fn complete(transcript: &Path, id: &str) {
    rewrite_meta(transcript, id, |m| m["finished"] = true.into());
    cool_agent(transcript, id);
}

fn snapshot(transcript: &Path) -> Snapshot {
    let (_, observer) = Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None)
}

fn deep_active() -> (TempDir, Snapshot) {
    let (tmp, transcript) = session_copy("session_deep");
    for id in DEEP_AGENTS {
        enable(&transcript, id);
    }
    mtime_ago(&transcript, 2);
    let i = snapshot(&transcript);
    (tmp, i)
}

fn check_geometry(q: &Frame) {
    let order: Vec<Region> = q.blocks.iter().map(|b| b.region).collect();
    assert_eq!(order, REGIONS, "vertical order of the regions");
    // With an outer border (18.8), the regions sit inside it: one line of
    // inset at the top and bottom, and one column of border plus one of breathing room on
    // each side.
    let (rx, ry): (u16, u16) = if q.outline.is_some() { (2, 1) } else { (0, 0) };
    let mut y = ry;
    for b in &q.blocks {
        assert_eq!(
            b.area.y, y,
            "{:?} starts where the previous one ends",
            b.region
        );
        assert_eq!(b.area.x, rx, "{:?} inset", b.region);
        assert_eq!(b.area.width, q.width - 2 * rx);
        assert!(b.lines.len() <= b.area.height as usize, "{:?}", b.region);
        for l in &b.lines {
            assert!(
                width_by_grapheme(l) <= (q.width - 2 * rx) as usize,
                "{:?} overflows the border: {l}",
                b.region
            );
        }
        y += b.area.height;
    }
    assert_eq!(y, q.height - ry, "sum of the heights = inner height");
}

// ---------------------------------------------------------------- 1.4

#[test]
fn snapshot_is_built_from_the_observer_over_session_deep() {
    let (_tmp, transcript) = session_copy("session_deep");
    let i = snapshot(&transcript);
    assert_eq!(i.tree.len(), 5);
    assert_eq!(i.counts.total(), 5);
    assert!(i.cpu.is_none(), "absent meter stays absent");
    assert!(!i.log_entries.is_empty());
    assert!(i.session.id.is_some());
    assert_eq!(i.view, View::default());
}

// ---------------------------------------------------------------- 2.1

#[test]
fn regions_in_order_with_root_agents_and_status_without_scrolling() {
    let (_tmp, i) = deep_active();
    assert_eq!(i.counts.running, 5);
    let q = layout(&i, 120, 40);
    check_geometry(&q);

    let graph = q.text(Region::Graph);
    assert!(graph.contains("claude ♛"), "root in the graph: {graph}");
    assert_eq!(
        q.graph.nodes.len(),
        5,
        "the five active ones are in the graph"
    );
    assert_eq!(q.graph.hidden, 0);

    let footer = q.text(Region::Footer);
    assert!(footer.contains("active 5"), "{footer}");
    assert!(footer.contains("busy"), "{footer}");
    assert!(q.text(Region::Title).contains("session "));
}

// ---------------------------------------------------------------- 2.2

#[test]
fn empty_state_without_a_subagents_directory() {
    let (_tmp, transcript) = session_copy("session_no_subagents_dir");
    let q = layout(&snapshot(&transcript), 100, 30);
    check_geometry(&q);
    assert!(q.text(Region::Graph).contains("no agents running"));
    assert!(q.text(Region::Graph).contains("session "));
}

#[test]
fn empty_state_with_all_agents_completed() {
    let (_tmp, transcript) = session_copy("session_basic");
    complete(&transcript, "a1b2c3d4e5f607182");
    let i = snapshot(&transcript);
    assert_eq!(i.counts.running, 0);
    assert_eq!(i.counts.completed, 1);
    let q = layout(&i, 100, 30);
    check_geometry(&q);
    assert!(q.text(Region::Graph).contains("no active agents"));
    assert!(q.text(Region::Footer).contains("done 1"));
}

// ---------------------------------------------------------------- 2.3

#[test]
fn width_table_and_nothing_overflows_the_border() {
    let cases: [(&str, usize); 6] = [
        ("abc", 3),
        ("ação", 4),
        ("😀", 2),
        ("日本語", 6),
        ("👨‍👩‍👧", 2),
        ("a😀日b", 6),
    ];
    for (text, expected) in cases {
        assert_eq!(width(text), expected, "{text}");
        for max in 0..=8 {
            let short = abbreviate(text, max);
            assert!(
                width_by_grapheme(&short) <= max,
                "{text:?} at {max}: {short:?}"
            );
        }
    }
    assert_eq!(abbreviate("日本語", 5), "日本…");
    assert_eq!(abbreviate("abcdef", 4), "abc…");
    assert_eq!(abbreviate("abc", 3), "abc");
}

proptest! {
    #[test]
    fn ascii_shortcut_equals_the_expensive_path(s in "[ -~]{0,80}") {
        prop_assert_eq!(width(&s), width_by_grapheme(&s));
    }

    #[test]
    fn ascii_shortcut_equals_the_expensive_path_for_any_ascii(bytes in proptest::collection::vec(0u8..128, 0..80)) {
        let s = String::from_utf8(bytes).expect("ascii");
        prop_assert_eq!(width(&s), width_by_grapheme(&s));
    }

    #[test]
    fn abbreviate_never_overflows(s in "\\PC{0,40}", max in 0usize..30) {
        prop_assert!(width_by_grapheme(&abbreviate(&s, max)) <= max);
    }
}

#[test]
fn expensive_path_counter_on_an_ascii_fixture_and_on_an_emoji_and_cjk_fixture() {
    // ASCII: nothing takes the expensive path, at widths where the lines fit.
    let (_tmp, i) = deep_active();
    reset_slow_path_counter();
    for wide in [120, 100] {
        check_geometry(&layout(&i, wide, 30));
    }
    assert_eq!(strings_on_slow_path(), 0, "fixture ASCII");

    // Emoji and CJK, generated here (outside tests/fixtures).
    let (_tmp2, transcript) = session_copy("session_deep");
    for id in DEEP_AGENTS {
        enable(&transcript, id);
        rewrite_meta(&transcript, id, |m| {
            m["description"] = format!("{}😀", "日本語".repeat(20)).into();
        });
    }
    let i = snapshot(&transcript);
    reset_slow_path_counter();
    let q = layout(&i, 120, 30);
    check_geometry(&q);
    assert!(strings_on_slow_path() > 0, "fixture with emoji/CJK");
    for wide in [1u16, 5, 20, 41, 80] {
        check_geometry(&layout(&i, wide, 30));
    }
}

// ---------------------------------------------------------------- 2.4

#[test]
fn contested_height_log_at_the_floor_and_tree_gets_the_rest() {
    let (_tmp, i) = deep_active();
    // The tree asks for what the real placement says; fixed = 3 (title, legend, status).
    let requested = layout(&i, 100, 80)
        .block(Region::Graph)
        .expect("graph")
        .area
        .height;
    assert!(
        requested >= 6,
        "five agents and the root ask for several lines: {requested}"
    );
    for height in (10..=40u16).rev() {
        let q = layout(&i, 100, height);
        check_geometry(&q);
        let graph = q.block(Region::Graph).expect("graph").area.height;
        let log = q.block(Region::Log).expect("log").area.height;
        let remains = height - 2 - 3; // border (2) + title, legend, status
        if remains >= requested + LOG_FLOOR {
            assert_eq!(graph, requested, "height {height}: whole tree");
            assert_eq!(
                log,
                remains - requested,
                "height {height}: log takes the rest"
            );
        } else {
            assert_eq!(log, LOG_FLOOR, "height {height}: log at the floor");
            assert_eq!(
                graph,
                remains - LOG_FLOOR,
                "height {height}: tree takes the rest"
            );
        }
        assert!(graph >= 1, "tree never collapsed (height {height})");
    }
}

// ---------------------------------------------------------------- regression (finding 12)

#[test]
fn cut_of_non_ascii_data_measuring_exactly_one_cell_more_does_not_overflow_the_border() {
    use monitor::tui::frame::LineBuilder;
    // `sessão` is deliberately kept in Portuguese: it is non-ASCII data (accented) used to exercise width cuts.
    // It measures 6; with a 6-cell limit the `sessão` body + rest does not fit, the remainder is 5 and the piece measures remainder + 1: the line used to overflow by 1 cell.
    for max in 1..=12usize {
        let mut m = LineBuilder::new();
        m.data("sessão").fixed("  long body");
        let line = m.up_to(max);
        assert!(width_by_grapheme(&line) <= max, "{max}: {line:?}");
    }
    let mut m = LineBuilder::new();
    m.data("sessão").fixed("  long body");
    assert_eq!(m.up_to(6), "sessã…");
}

// ---------------------------------------------------------------- 18.8

#[test]
fn closed_outer_border_with_inset_regions_and_no_line_above_the_inner_width() {
    use monitor::tui::draw::draw;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let (_tmp, i) = deep_active();
    for wide in [80u16, 100, 110, 132] {
        for alt in [24u16, 30, 40] {
            let q = layout(&i, wide, alt);
            assert!(q.outline.is_some(), "{wide}x{alt}");
            check_geometry(&q);
            // No region in column 0 nor in the last one, nor in the first/last line.
            for b in &q.blocks {
                assert!(
                    b.area.x >= 2 && b.area.x + b.area.width <= wide - 2,
                    "border and breathing room"
                );
                assert!(b.area.y >= 1 && b.area.y + b.area.height < alt);
                for l in &b.lines {
                    assert!(width_by_grapheme(l) <= (wide - 4) as usize, "{wide}: {l}");
                }
            }
            // Really drawn: closed at the four corners and on the four borders.
            let mut t = Terminal::new(TestBackend::new(wide, alt)).expect("terminal");
            t.draw(|f| draw(f, &q)).expect("draw");
            let buf = t.backend().buffer();
            let c = |x: u16, y: u16| buf[(x, y)].symbol().to_owned();
            assert_eq!(
                [c(0, 0), c(wide - 1, 0), c(0, alt - 1), c(wide - 1, alt - 1)],
                ["╭", "╮", "╰", "╯"],
                "{wide}x{alt}"
            );
            for x in 1..wide - 1 {
                assert_eq!((c(x, 0).as_str(), c(x, alt - 1).as_str()), ("─", "─"));
            }
            for y in 1..alt - 1 {
                assert_eq!((c(0, y).as_str(), c(wide - 1, y).as_str()), ("│", "│"));
            }
            // The border is the only thing on the edges: the content starts inside.
            // The breathing room: column 1 stays empty, the content starts at 2.
            assert_eq!(c(1, 1), " ");
            assert_ne!(c(2, 1), " ");
        }
    }
}

#[test]
fn outer_border_yields_first_on_a_small_terminal_and_the_tree_never_disappears() {
    let (_tmp, i) = deep_active();
    // Without height for the five regions inside it, the border does not appear.
    for (l, a) in [(80u16, 9u16), (80, 5), (10, 30), (13, 30), (40, 3)] {
        let q = layout(&i, l, a);
        assert!(q.outline.is_none(), "{l}x{a}");
        assert!(q.graph.root.is_some(), "{l}x{a}: the root is there");
    }
    // At the smallest size with a border, the panel stays usable: five regions and a tree.
    let q = layout(&i, 14, 10);
    assert!(q.outline.is_some());
    assert_eq!(
        q.blocks.iter().filter(|b| b.area.height > 0).count(),
        5,
        "five regions inside the border"
    );
    assert!(q.graph.root.is_some());
}
