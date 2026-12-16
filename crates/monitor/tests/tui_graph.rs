//! Tasks 3.x and 4.x: session node, horizontal tree, connectors and
//! passthrough node. No terminal; fixtures always copied to a temporary directory.

mod common;

use common::synthetic::{chain, snapshot as synthetic};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::frame::{Frame, Region};
use monitor::tui::graph::{FrameNode, Shape, Stage};
use monitor::tui::layout::{Snapshot, View, indicator, layout, layout_with_stage};
use monitor::tui::theme::{Family, Role, Theme};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const A: [&str; 5] = [
    "a0000000000000001",
    "a0000000000000002",
    "a0000000000000003",
    "a0000000000000004",
    "a0000000000000005",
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

/// New running agent, child of `parent`, from the files of `template`.
fn new_agent(transcript: &Path, template: &str, id: &str, parent: &str) {
    fs::copy(
        agent_transcript(transcript, template),
        agent_transcript(transcript, id),
    )
    .expect("copy the agent transcript");
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(agent_meta(transcript, template)).expect("meta"))
            .expect("json");
    meta["parentAgentId"] = parent.into();
    meta["toolUseId"] = format!("toolu_{id}").into();
    fs::write(agent_meta(transcript, id), meta.to_string()).expect("write meta");
    enable(transcript, id);
}

fn snapshot(transcript: &Path) -> Snapshot {
    let (_, observer) = Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    let mut s = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    // `tui_graph` exercises the standard single-pane horizontal tree engine;
    // Claude Octopus dual-view is covered by `tui_swarm_graph`.
    s.session.platform = None;
    s
}

fn deep_active() -> (TempDir, PathBuf, Snapshot) {
    let (tmp, transcript) = session_copy("session_deep");
    for id in A {
        enable(&transcript, id);
    }
    mtime_ago(&transcript, 2);
    let i = snapshot(&transcript);
    (tmp, transcript, i)
}

fn graph_lines(q: &Frame) -> &[String] {
    &q.block(Region::Graph).expect("graph").lines
}

fn graph_y(q: &Frame) -> u16 {
    q.block(Region::Graph).expect("graph").area.y
}

/// Screen column where the graph region starts (1: inside the border).
fn graph_x(q: &Frame) -> u16 {
    q.block(Region::Graph).expect("graph").area.x
}

/// Text of a rectangle of the graph region (lines only with width-1 cells).
fn text_in(q: &Frame, x: u16, y: u16, width: u16, height: u16) -> Vec<String> {
    (0..height)
        .map(|r| {
            graph_lines(q)[(y - graph_y(q) + r) as usize]
                .chars()
                .skip((x - graph_x(q)) as usize)
                .take(width as usize)
                .collect()
        })
        .collect()
}

fn text_of_node(q: &Frame, no: &FrameNode) -> Vec<String> {
    text_in(q, no.area.x, no.area.y, no.area.width, no.area.height)
}

fn root_text(q: &Frame) -> Vec<String> {
    let r = q.graph.root.expect("root");
    text_in(q, r.x, r.y, r.width, r.height)
}

/// The running glyph on the top border of a box (`╭ title ⠿ ──╮`).
fn title_glyph(top: &str) -> char {
    top.chars()
        .find(|c| !c.is_alphabetic() && !" ╭╮─┄".contains(*c))
        .expect("glyph in the box title")
}

/// Content lines of a node: without the two border ones and without the two sides.
fn content_in(q: &Frame, no: &FrameNode) -> Vec<String> {
    let lines = text_of_node(q, no);
    lines[1..lines.len() - 1]
        .iter()
        .map(|l| {
            let mut c = l.chars();
            c.next();
            c.next_back();
            c.collect()
        })
        .collect()
}

fn char_at(q: &Frame, x: u16, y: u16) -> Option<char> {
    graph_lines(q)[(y - graph_y(q)) as usize]
        .chars()
        .nth((x - graph_x(q)) as usize)
}

// ---------------------------------------------------------------- 3.1

#[test]
fn root_with_a_complete_turn_shows_model_effort_in_text_and_graphic_and_advisor() {
    let (_tmp, transcript) = session_copy("session_basic");
    let i = snapshot(&transcript);
    assert_eq!(i.session.advisor.as_deref(), Some("claude-opus-5-5"));
    let root = root_text(&layout(&i, 120, 40)).join("\n");
    // Name abbreviated only in the display: `claude-opus-5` -> `opus-5`.
    assert!(root.contains("model:    opus-5 "), "{root}");
    assert!(
        root.contains("effort:   ▮▮▮▯▯ high"),
        "text and graphic form: {root}"
    );
    assert!(root.contains("advisor:  opus-5.5"), "{root}");
    assert!(!root.contains("claude-"), "{root}");
    // The box does not repeat the id (it is in the title bar) nor the state (it is the
    // title glyph; the text stays in the footer, 18.1).
    assert!(
        !root.contains("1b15") && !root.contains("session 5e55"),
        "{root}"
    );
    assert!(!root.contains("idle") && !root.contains("busy"), "{root}");
}

#[test]
fn root_without_advisor_omits_the_field_instead_of_showing_empty() {
    let (_tmp, transcript) = session_copy("session_basic");
    let mut i = snapshot(&transcript);
    i.session.advisor = None;
    let root = root_text(&layout(&i, 120, 40));
    let together = root.join("\n");
    assert!(
        !together.contains("advisor"),
        "absent advisor is omitted: {together}"
    );
    for line in &root {
        let l = line.trim_end_matches(['│', ' ']);
        assert!(!l.ends_with(':'), "{l:?}");
    }
    assert_eq!(
        root.len(),
        2 + 2,
        "without the advisor line: two of content plus the two of the border"
    );
}

#[test]
fn root_without_model_or_effort_shows_unknown_and_never_a_default() {
    let (_tmp, transcript) = session_copy("session_deep");
    let i = snapshot(&transcript);
    assert!(i.session.model.is_none() && i.session.effort.is_none());
    let root = root_text(&layout(&i, 120, 40)).join("\n");
    assert!(root.contains("model:    unknown"), "{root}");
    assert!(root.contains("effort:   unknown"), "{root}");
    assert!(
        !root.contains('▮') && !root.contains('▯'),
        "without level, without graphic: {root}"
    );
    assert!(!root.contains("advisor"));
}

#[test]
fn effort_in_graphic_form_grows_with_the_level_and_odd_level_stays_text_only() {
    let mut i = synthetic(&[]);
    for (level, full_ones) in [
        ("low", 1),
        ("medium", 2),
        ("high", 3),
        ("xhigh", 4),
        ("max", 5),
    ] {
        i.session.effort = Some(level.into());
        let root = root_text(&layout(&i, 120, 40)).join("\n");
        assert_eq!(root.matches('▮').count(), full_ones, "{level}: {root}");
        assert_eq!(root.matches('▯').count(), 5 - full_ones, "{level}: {root}");
    }
    i.session.effort = Some("turbo".into());
    let root = root_text(&layout(&i, 120, 40)).join("\n");
    assert!(
        root.contains("effort:   turbo") && !root.contains('▮'),
        "{root}"
    );
}

// ---------------------------------------------------------------- 3.2

#[test]
fn busy_indicator_advances_with_the_tick_and_idle_is_a_single_glyph() {
    let busy: Vec<char> = (0..20).map(|t| indicator(t, true)).collect();
    for pair in busy.windows(2) {
        assert_ne!(pair[0], pair[1], "advances on every tick: {busy:?}");
    }
    assert_eq!(indicator(0, true), indicator(10, true), "the cycle closes");
    let idle: std::collections::BTreeSet<char> = (0..100).map(|t| indicator(t, false)).collect();
    assert_eq!(idle.len(), 1, "100 ticks idle: {idle:?}");
    assert!(!busy.contains(idle.iter().next().expect("one glyph")));
}

#[test]
fn root_and_running_nodes_use_the_same_glyph_on_the_same_tick() {
    let (_tmp, _t, i) = deep_active();
    assert!(i.session.busy);
    let mut seen = Vec::new();
    for t in 0..12u64 {
        let q = layout_with_stage(&i.clone().with_tick(t), 200, 60, Some(Stage::Full));
        let root = root_text(&q);
        let root_glyph = title_glyph(&root[0]);
        assert_eq!(root_glyph, indicator(t, true));
        assert_eq!(q.graph.nodes.len(), 5);
        for no in &q.graph.nodes {
            let g = text_of_node(&q, no)[1].chars().nth(2).expect("node glyph");
            assert_eq!(
                g,
                root_glyph,
                "tick {t}: node {} different from the root",
                no.id.as_str()
            );
        }
        seen.push(root_glyph);
    }
    for pair in seen.windows(2) {
        assert_ne!(pair[0], pair[1], "advances with the tick: {seen:?}");
    }
}

/// With the session idle only the **root** stays static: the running node keeps
/// moving, because it is the one doing the work.
#[test]
fn idle_the_root_stays_static_and_the_running_nodes_keep_moving() {
    let (_tmp, _t, mut i) = deep_active();
    i.session.busy = false;
    let mut glyphs = std::collections::BTreeSet::new();
    // Glyph of each live node, tick by tick: without any `Shape::Active` node the
    // half "(ii) the live node moves" would pass vacuously.
    let mut live_per_tick: Vec<Vec<(String, char)>> = Vec::new();
    for t in 0..100u64 {
        let q = layout_with_stage(&i.clone().with_tick(t), 200, 60, Some(Stage::Full));
        glyphs.insert(title_glyph(&root_text(&q)[0]));
        let mut live_count = Vec::new();
        for no in q.graph.nodes.iter().filter(|n| n.shape == Shape::Active) {
            let g = text_of_node(&q, no)[1].chars().nth(2).expect("glyph");
            assert_eq!(g, indicator(t, true), "tick {t}: node {}", no.id.as_str());
            live_count.push((no.id.as_str().to_owned(), g));
        }
        assert!(
            !live_count.is_empty(),
            "tick {t}: no `Shape::Active` node in the scenario — \
             the running-node part of the test would assert nothing"
        );
        live_per_tick.push(live_count);
    }
    assert_eq!(
        live_per_tick[0].len(),
        5,
        "the five agents of session_deep are running"
    );
    // Movement asserted directly, without depending on equality with
    // `indicator`: the glyph of each live node changes from one tick to the next.
    for (t, pair) in live_per_tick.windows(2).enumerate() {
        assert_eq!(
            pair[0].len(),
            pair[1].len(),
            "tick {t}: nodes came in/went out"
        );
        for (a, b) in pair[0].iter().zip(&pair[1]) {
            assert_eq!(a.0, b.0, "same node order in both ticks");
            assert_ne!(
                a.1,
                b.1,
                "tick {t} -> {}: the live node {} stood still ({:?})",
                t + 1,
                a.0,
                a.1
            );
        }
    }
    assert_eq!(
        glyphs.len(),
        1,
        "a single glyph in the root over 100 ticks: {glyphs:?}"
    );
    // The state in text stays in the footer: the title glyph is not the only carrier.
    assert!(layout(&i, 200, 60).text(Region::Footer).contains("○ idle"));
}

/// With no work at all (idle session **and** no running agent) the whole
/// graph stays frozen: the root with a single glyph and not a single cell or highlight
/// different from one tick to the next — it is the near-zero cost guarantee at the
/// graph level, not only in the count of draws (13.2) or in the pulse (theme).
#[test]
fn without_work_the_root_and_the_nodes_stay_still_across_the_ticks() {
    use common::synthetic::{Spec, Status};
    let done = |parent: Option<usize>, n: usize| Spec {
        state: Status::Done,
        ..Spec::live(parent, n)
    };

    // (i) Nothing live: the tree disappears, and neither the root nor the graph region change.
    let mut i = synthetic(&[done(None, 0), done(Some(0), 1)]);
    i.session.busy = false;
    assert_eq!(i.counts.running, 0, "the scenario has no work");
    let frame = |i: &Snapshot, t: u64| {
        layout_with_stage(&i.clone().with_tick(t), 200, 60, Some(Stage::Full))
    };
    let q0 = frame(&i, 0);
    assert!(
        q0.graph.nodes.is_empty(),
        "without a live agent there is no node in the tree"
    );
    let root_glyph = title_glyph(&root_text(&q0)[0]);
    for t in 1..40u64 {
        let q = frame(&i, t);
        assert_eq!(
            title_glyph(&root_text(&q)[0]),
            root_glyph,
            "tick {t}: the idle root changed glyph"
        );
        assert_eq!(
            graph_lines(&q),
            graph_lines(&q0),
            "tick {t}: some graph cell changed without work"
        );
        assert_eq!(
            q.graph.highlights, q0.graph.highlights,
            "tick {t}: some graph highlight changed without work"
        );
    }

    // (ii) With nodes in the tree: a completed passthrough one (it only exists because of
    // a live descendant) never moves, tick by tick, unlike the live one.
    let mut i = synthetic(&[done(None, 0), Spec::live(Some(0), 1)]);
    i.session.busy = false;
    let p0 = frame(&i, 0);
    let passthrough: Vec<&FrameNode> = p0
        .graph
        .nodes
        .iter()
        .filter(|n| n.shape == Shape::Passthrough)
        .collect();
    assert!(
        !passthrough.is_empty(),
        "the scenario needs at least one passthrough node: {:?}",
        p0.graph
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n.shape))
            .collect::<Vec<_>>()
    );
    let texts: Vec<Vec<String>> = passthrough.iter().map(|n| text_of_node(&p0, n)).collect();
    for t in 1..40u64 {
        let q = frame(&i, t);
        for (no, before) in passthrough.iter().zip(&texts) {
            assert_eq!(
                &text_of_node(&q, no),
                before,
                "tick {t}: the passthrough node {} moved",
                no.id.as_str()
            );
        }
        assert_eq!(
            title_glyph(&root_text(&q)[0]),
            root_glyph,
            "tick {t}: the idle root changed glyph"
        );
    }
}

// ---------------------------------------------------------------- 4.1

#[test]
fn compact_node_has_one_content_line_title_with_type_and_model_without_meter_or_bar() {
    let (_tmp, _t, i) = deep_active();
    let q = layout_with_stage(&i, 200, 60, Some(Stage::Full));
    assert_eq!(q.graph.nodes.len(), 5);
    for no in &q.graph.nodes {
        assert_eq!(no.area.height, 3, "one content line and two of border");
        let lines = content_in(&q, no);
        assert_eq!(lines.len(), 1, "at most two content lines");
        assert!(lines[0].contains("demo subagent task"), "{lines:?}");
        // The agent name and the square, with the model in text, in the border title.
        let title = &text_of_node(&q, no)[0];
        assert!(title.contains('■'), "square in the title: {title}");
        assert!(
            title.contains("coordinator") || title.contains("general"),
            "agent name: {title}"
        );
        assert!(
            title.contains("unknown") || title.contains("opus"),
            "{title}"
        );
        for l in lines.iter().chain(std::iter::once(title)) {
            for forbidden in ['%', '█', '▓', '▒', '░', '▌', '▮', '▯', '|'] {
                assert!(!l.contains(forbidden), "{forbidden:?} in a node: {l}");
            }
        }
        for l in &lines {
            assert!(
                !l.chars().any(|c| c.is_ascii_digit()),
                "number in a node: {l}"
            );
        }
    }
}

#[test]
fn long_description_and_long_model_name_remove_neither_name_nor_square() {
    // Finding 13: a long title made the rest of the card disappear.
    let (_tmp, transcript) = session_copy("session_deep");
    for id in A {
        enable(&transcript, id);
        rewrite_meta(&transcript, id, |m| {
            m["description"] = "review the payments module and check every integration contract \
                                with the partner before the closing date"
                .into();
            m["model"] = "claude-opus-5-20251101-edition-with-a-very-long-name-for-testing".into();
        });
    }
    mtime_ago(&transcript, 2);
    let i = snapshot(&transcript);
    for (width, height) in [(200u16, 60u16), (150, 50), (120, 40)] {
        let q = layout_with_stage(&i, width, height, Some(Stage::Full));
        assert_eq!(q.graph.nodes.len(), 5, "{width}x{height}: all fit");
        for no in &q.graph.nodes {
            assert_eq!(
                no.area.height, 3,
                "the reserved height is the final one, border included"
            );
            let lines = content_in(&q, no);
            assert!(lines[0].contains('…'), "abbreviated description: {lines:?}");
            // Name, square and model (abbreviated so that it does not become another) in the title.
            let title = &text_of_node(&q, no)[0];
            assert!(title.contains('■'), "square present: {title}");
            assert!(
                title.contains("coordinator") || title.contains("general"),
                "name present: {title}"
            );
            assert!(
                title.contains("■ claud") && title.contains("…"),
                "model in text, cut with an ellipsis: {title}"
            );
            // The square has the color of the model's family (opus).
            let col = title.chars().position(|c| c == '■').expect("square") as u16;
            let d = q
                .graph
                .highlights
                .iter()
                .find(|d| d.x == no.area.x + col && d.y == no.area.y)
                .expect("square highlight");
            assert_eq!(d.role, Role::Family(Family::Opus));
        }
    }
}

// ---------------------------------------------------------------- 4.2

#[test]
fn session_deep_has_three_columns_in_ascending_order_of_position() {
    let (_tmp, _t, i) = deep_active();
    let q = layout(&i, 160, 50);
    assert_eq!(q.graph.hidden, 0);
    let root = q.graph.root.expect("root");
    let mut x_per_column = std::collections::BTreeMap::new();
    for no in &q.graph.nodes {
        let x = x_per_column.entry(no.column).or_insert(no.area.x);
        assert_eq!(*x, no.area.x, "same column, same x");
    }
    let columns: Vec<usize> = x_per_column.keys().copied().collect();
    assert_eq!(columns, [1, 2, 3], "session -> subagent -> sub-subagent");
    let xs: Vec<u16> = x_per_column.values().copied().collect();
    assert!(
        root.x + root.width < xs[0] && xs[0] < xs[1] && xs[1] < xs[2],
        "{xs:?}"
    );
    // Whoever was spawned by another agent is in the column right after theirs.
    let column_of = |id: &str| {
        q.graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .map(|n| n.column)
    };
    assert_eq!(column_of(A[0]), Some(1));
    assert_eq!((column_of(A[1]), column_of(A[2])), (Some(2), Some(2)));
    assert_eq!((column_of(A[3]), column_of(A[4])), (Some(3), Some(3)));
}

#[test]
fn six_level_tree_has_six_columns_with_no_fixed_limit() {
    let i = synthetic(&chain(6));
    let q = layout(&i, 200, 40);
    assert_eq!(q.graph.hidden, 0);
    let mut xs: Vec<(usize, u16)> = q.graph.nodes.iter().map(|n| (n.column, n.area.x)).collect();
    xs.sort_unstable();
    assert_eq!(
        xs.iter().map(|c| c.0).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6]
    );
    assert!(
        xs.windows(2).all(|p| p[0].1 < p[1].1),
        "ascending x: {xs:?}"
    );
    let i = synthetic(&chain(8));
    assert_eq!(layout(&i, 200, 40).graph.nodes.len(), 8, "eight levels too");
}

// ---------------------------------------------------------------- 4.3

#[test]
fn arrow_aligned_to_the_vertical_center_of_the_target_in_the_four_steps() {
    let (_tmp, _t, i) = deep_active();
    for stage in Stage::ALL {
        let q = layout_with_stage(&i, 200, 60, Some(stage));
        assert_eq!(q.graph.nodes.len(), 5, "{stage:?}");
        let h = match stage {
            Stage::Mark => 1,
            _ => 3,
        };
        let mut arrows = 0;
        for no in &q.graph.nodes {
            assert_eq!(no.area.height, h, "{stage:?}");
            let center = no.area.y + (no.area.height - 1) / 2;
            assert_eq!(
                no.arrow,
                (no.area.x - 1, center),
                "{stage:?}: arrow at the center of the target"
            );
            assert_eq!(char_at(&q, no.arrow.0, no.arrow.1), Some('▶'), "{stage:?}");
            // And on no other line of the node.
            let in_column = (no.area.y..no.area.y + no.area.height)
                .filter(|&y| char_at(&q, no.area.x - 1, y) == Some('▶'))
                .count();
            assert_eq!(in_column, 1, "{stage:?}: one arrow per node");
            // The arrow is highlighted (bold, its own role).
            assert!(
                q.graph
                    .highlights
                    .iter()
                    .any(|d| d.role == Role::Arrow && (d.x, d.y) == no.arrow && d.bold),
                "{stage:?}"
            );
            arrows += 1;
        }
        // No node without an entry connector: as many arrows as nodes.
        let total: usize = graph_lines(&q).iter().map(|l| l.matches('▶').count()).sum();
        assert_eq!(total, arrows, "{stage:?}");
    }
}

// ---------------------------------------------------------------- 4.4

#[test]
fn finished_ancestor_with_live_descendant_becomes_a_passthrough_node_linked_to_the_root() {
    // Grandparent (A1) and parent (A2) completed; only the grandchild A4 running.
    let (_tmp, transcript) = session_copy("session_deep");
    enable(&transcript, A[3]);
    mtime_ago(&transcript, 2);
    let i = snapshot(&transcript);
    assert_eq!(i.counts.running, 1);
    let mut q = layout_with_stage(&i, 200, 40, Some(Stage::Full));
    let ids: Vec<(&str, Shape, usize)> = q
        .graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.shape, n.column))
        .collect();
    assert_eq!(
        ids,
        [
            (A[0], Shape::Passthrough, 1),
            (A[1], Shape::Passthrough, 2),
            (A[3], Shape::Active, 3),
        ],
        "A3 and A5 completed and off the path do not appear"
    );
    // With no color at all (NO_COLOR): the text alone tells passthrough from active.
    q.graph.highlights.clear();
    for no in &q.graph.nodes {
        let lines = content_in(&q, no);
        let side = text_of_node(&q, no)[1].chars().next();
        match no.shape {
            Shape::Passthrough => {
                assert_eq!(
                    side,
                    Some('┆'),
                    "passthrough has another box shape: {lines:?}"
                );
                assert!(lines[0].contains("done"), "state in text: {lines:?}");
            }
            Shape::Active => assert_eq!(side, Some('│'), "{lines:?}"),
        }
        // All connected: each node has the entry arrow.
        assert_eq!(char_at(&q, no.arrow.0, no.arrow.1), Some('▶'));
    }
    // The grandchild is still linked to the main session through the tree: the grandparent's arrow leaves the root.
    let a1 = &q.graph.nodes[0];
    let root = q.graph.root.expect("root");
    let a1_line = graph_lines(&q)[(a1.arrow.1 - graph_y(&q)) as usize].as_str();
    assert!(
        a1_line
            .chars()
            .nth(root.width as usize)
            .is_some_and(|c| "•─┈┌└├┬┴┼┤┐┘".contains(c))
    );
}

#[test]
fn interrupted_or_unknown_agent_stays_in_the_tree_only_if_on_a_path() {
    for (fixture, id, state) in [
        ("session_agent_stopped", A[3], "stopped"),
        ("session_agent_unknown", A[4], "unknown"),
    ] {
        // Off the path: no running agent, so nothing in the tree.
        let (_tmp, transcript) = session_copy(fixture);
        cool_agent(&transcript, id);
        let i = snapshot(&transcript);
        assert_eq!(i.counts.running, 0, "{fixture}");
        let q = layout(&i, 160, 40);
        assert!(
            q.graph.nodes.is_empty(),
            "{fixture}: {:?}",
            q.graph.nodes.len()
        );
        let graph = q.text(Region::Graph);
        assert!(graph.contains("no agents running"), "{fixture}");
        // To the right of the root (the root itself may say "unknown" for the model).
        let root_w = q.graph.root.expect("root").width as usize;
        let tree: String = graph_lines(&q)
            .iter()
            .map(|l| l.chars().skip(root_w).collect::<String>())
            .collect();
        assert!(
            !tree.contains(state),
            "{fixture}: state off the path does not appear"
        );

        // On the path of a running descendant: it appears, with the state in text.
        new_agent(&transcript, A[0], "a0000000000000006", id);
        mtime_ago(&transcript, 2);
        let i = snapshot(&transcript);
        assert_eq!(i.counts.running, 1, "{fixture}");
        let q = layout_with_stage(&i, 200, 50, Some(Stage::Full));
        let no = q
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == id)
            .expect("on the path");
        assert_eq!(no.shape, Shape::Passthrough, "{fixture}");
        assert!(
            text_of_node(&q, no).join("\n").contains(state),
            "{fixture}: {state} in text"
        );
        let live = q
            .graph
            .nodes
            .iter()
            .find(|n| n.id.as_str() == "a0000000000000006")
            .expect("live");
        assert_eq!(live.shape, Shape::Active);
        assert!(!text_of_node(&q, live).join("\n").contains(state));
    }
}

// ---------------------------------------------------------------- 4.5

#[test]
fn agent_that_completes_leaves_the_tree_within_one_second_and_the_footer_counts_it() {
    let (_tmp, transcript) = session_copy("session_basic");
    let agent = "a1b2c3d4e5f607182";
    enable(&transcript, agent);
    let (mut poller, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(200),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    let frame = |o: &Observer| {
        let i = Snapshot::from_observer(o, Theme::default(), View::default(), now(), None);
        layout(&i, 120, 40)
    };
    let before = frame(&observer);
    assert_eq!(before.graph.nodes.len(), 1, "the agent is in the tree");
    assert!(before.text(Region::Graph).contains("claude-code-guide"));
    assert!(before.text(Region::Footer).contains("done 0"));

    complete(&transcript, agent);
    let start = Instant::now();
    let after = loop {
        std::thread::sleep(Duration::from_millis(200));
        observer.update(poller.poll().expect("poll"));
        let q = frame(&observer);
        if q.graph.nodes.is_empty() {
            break q;
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "the agent did not leave within 1 s"
        );
    };
    println!("4.5: the node left the tree in {:?}", start.elapsed());
    assert!(!after.text(Region::Graph).contains("claude-code-guide"));
    assert!(after.text(Region::Graph).contains("no active agents"));
    assert!(
        after.text(Region::Footer).contains("done 1"),
        "{}",
        after.text(Region::Footer)
    );
}

// ---------------------------------------------------------------- 4.6

/// Column (in cells) of the first character `c` in `line`, starting from `from`.
fn cell(q: &Frame, x: u16, y: u16) -> Option<char> {
    let mut col = 0usize;
    for (g, w) in
        monitor::tui::frame::graphemes_with_width(&graph_lines(q)[(y - graph_y(q)) as usize])
    {
        if col == (x - graph_x(q)) as usize {
            return g.chars().next();
        }
        col += w;
    }
    None
}

#[test]
fn box_fills_exactly_the_reserved_rectangle_at_several_widths() {
    let (_tmp, _t, i) = deep_active();
    for width in [200u16, 120, 90, 70] {
        for stage in [Stage::Full, Stage::NoName, Stage::DescriptionOnly] {
            let q = layout_with_stage(&i, width, 60, Some(stage));
            assert!(!q.graph.nodes.is_empty(), "{width} {stage:?}");
            for no in &q.graph.nodes {
                let a = no.area;
                // What the placer reserved: content plus two border lines.
                assert_eq!(a.height, stage.content_lines() + 2, "{width} {stage:?}");
                assert_eq!(a.width, q.graph.node_width);
                let (r, b) = (a.width - 1, a.height - 1);
                // And what was drawn: the four corners exactly in it.
                let corners = [
                    cell(&q, a.x, a.y),
                    cell(&q, a.x + r, a.y),
                    cell(&q, a.x, a.y + b),
                    cell(&q, a.x + r, a.y + b),
                ];
                assert_eq!(
                    corners,
                    [Some('╭'), Some('╮'), Some('╰'), Some('╯')],
                    "{width} {stage:?} {a:?}"
                );
                // Sides on the content lines, in the first and the last column.
                for y in a.y + 1..a.y + b {
                    let side = if no.shape == Shape::Active {
                        '│'
                    } else {
                        '┆'
                    };
                    assert_eq!(cell(&q, a.x, y), Some(side));
                    assert_eq!(cell(&q, a.x + r, y), Some(side));
                }
            }
        }
    }
}

#[test]
fn the_border_counts_toward_the_height_of_each_candidate_step() {
    // Three running agents that are children of the session: the full node asks for 3 lines
    // each (1 of content and 2 of border; the name goes in the title).
    // On a wide terminal:
    // - 9 lines (3*3): fits in 1 column at Stage::Full.
    // - 7 lines (2*3 + 1 bus): wraps into 2 columns (2+1) at Stage::Full.
    // - 4 lines (1*3 + 1 bus): wraps into 3 columns (1+1+1) at Stage::Full.
    // - 3 lines (< 1*3 + 1 bus): 3-line bordered nodes no longer fit even wrapped, so Mark takes over.
    use monitor::tui::layout::LOG_FLOOR;
    let i = synthetic(&common::synthetic::fan(3, 0));
    // border 2 + title 1 + legend 1 + footer 1 + log at the floor + tree.
    let fixed = 2 + 1 + 1 + 1 + LOG_FLOOR;
    let q = layout(&i, 200, fixed + 9);
    assert_eq!((q.graph.stage, q.graph.hidden), (Stage::Full, 0));
    assert_eq!(q.graph.node_height, 3);
    assert_eq!(q.graph.wrap_columns, 1);

    let q2 = layout(&i, 200, fixed + 7);
    assert_eq!((q2.graph.stage, q2.graph.hidden), (Stage::Full, 0));
    assert_eq!(q2.graph.node_height, 3);
    assert_eq!(q2.graph.wrap_columns, 2);

    let q3 = layout(&i, 200, fixed + 4);
    assert_eq!((q3.graph.stage, q3.graph.hidden), (Stage::Full, 0));
    assert_eq!(q3.graph.node_height, 3);
    assert_eq!(q3.graph.wrap_columns, 3);

    let q_mark = layout(&i, 200, fixed + 3);
    assert_eq!((q_mark.graph.stage, q_mark.graph.hidden), (Stage::Mark, 0));
    assert_eq!(q_mark.graph.node_height, 1);
}

#[test]
fn at_the_marker_step_the_border_disappears_together_with_the_text() {
    let (_tmp, _t, i) = deep_active();
    let q = layout_with_stage(&i, 200, 60, Some(Stage::Mark));
    assert_eq!(q.graph.nodes.len(), 5);
    for no in &q.graph.nodes {
        assert_eq!((no.area.width, no.area.height), (1, 1), "only the mark");
        assert_eq!(text_of_node(&q, no), ["■"]);
    }
}

#[test]
fn root_has_a_box_with_title_and_glyph_and_without_width_becomes_plain_text() {
    let (_tmp, _t, i) = deep_active();
    let q = layout(&i, 200, 60);
    let root = root_text(&q);
    assert!(
        root[0].starts_with('╭') && root[0].contains("main session"),
        "{root:?}"
    );
    assert!(root.last().expect("base").starts_with('╰'));
    assert_eq!(q.graph.root.expect("root").height as usize, root.len());
    // Without room for the box, the text remains, and the busy indicator continues.
    let q = layout(&i, 5, 12);
    let all = q.text(Region::Graph);
    assert!(!all.contains('╭'), "{all}");
}

// ---------------------------------------------------------------- 18.1

#[test]
fn root_box_aligns_the_values_in_the_same_column_and_carries_the_state_in_the_title() {
    let (_tmp, transcript) = session_copy("session_basic");
    let mut i = snapshot(&transcript);
    i.session.busy = false;
    let id = i.session.id.clone().expect("session id");
    let root = root_text(&layout(&i, 120, 40));
    // With advisor: model, advisor and effort; plus the two border lines.
    assert_eq!(root.len(), 3 + 2, "{root:?}");
    assert!(
        !root.join("\n").contains(&id[..8]),
        "the id stays in the title bar"
    );
    // Idle: static `○` in the box title.
    assert_eq!(title_glyph(&root[0]), '○', "{}", root[0]);
    // Labels with colons and values all starting at the same column.
    let columns: Vec<usize> = ["model:", "advisor:", "effort:"]
        .iter()
        .map(|label| {
            let line = root.iter().find(|l| l.contains(label)).expect(label);
            let after = line.split_once(label).expect("label").1;
            let spaces = after.chars().take_while(|c| *c == ' ').count();
            assert!(spaces >= 1, "{line}");
            let before = line.split_once(label).expect("label").0.chars().count();
            before + label.chars().count() + spaces
        })
        .collect();
    assert!(
        columns.windows(2).all(|p| p[0] == p[1]),
        "{columns:?}: {root:?}"
    );
    // Busy: the title glyph moves with the tick; the state in text stays
    // in the footer in both cases (the glyph is not the only carrier, finding 16).
    i.session.busy = true;
    let (a, b) = (
        root_text(&layout(&i.clone().with_tick(0), 120, 40)),
        root_text(&layout(&i.clone().with_tick(1), 120, 40)),
    );
    assert_ne!(title_glyph(&a[0]), title_glyph(&b[0]));
    assert_ne!(title_glyph(&a[0]), '○');
    assert!(layout(&i, 120, 40).text(Region::Footer).contains("● busy"));
    i.session.busy = false;
    assert!(layout(&i, 120, 40).text(Region::Footer).contains("○ idle"));
}

// ---------------------------------------------------------------- 18.2

#[test]
fn model_abbreviated_only_in_display_and_unknown_name_appears_whole() {
    use monitor::tui::layout::abbreviate_model;
    for (name, expected) in [
        ("claude-opus-5", "opus-5"),
        ("claude-opus-5-5", "opus-5.5"),
        ("claude-sonnet-5-5", "sonnet-5.5"),
        ("claude-haiku-4-5", "haiku-4.5"),
        ("claude-sonnet-4", "sonnet-4"),
        ("claude-opus-4-6[1m]", "opus-4.6[1m]"),
        // Does not match: appears whole, never cut or rewritten.
        ("claude-sonnet-4-20250514", "claude-sonnet-4-20250514"),
        ("claude-opus-5-5-20260101", "claude-opus-5-5-20260101"),
        ("claude-3-5-sonnet", "claude-3-5-sonnet"),
        ("claude-mistral-5", "claude-mistral-5"),
        ("claude-opus-", "claude-opus-"),
        ("claude-opus-x", "claude-opus-x"),
        ("Claude-Opus-5", "Claude-Opus-5"),
        ("gpt-5", "gpt-5"),
        ("opus-5", "opus-5"),
        ("", ""),
    ] {
        assert_eq!(abbreviate_model(name), expected, "{name:?}");
    }
    // In the box: empty name is unknown; the state keeps the full name.
    let mut i = synthetic(&[]);
    i.session.model = Some("claude-opus-5".into());
    i.session.advisor = Some("new-model-nobody-knows-it".into());
    let root = root_text(&layout(&i, 200, 40)).join("\n");
    assert!(
        root.contains("opus-5") && !root.contains("claude-opus-5"),
        "{root}"
    );
    // Does not fit in the column: cuts with `…` (explicit cut) and the height does not change.
    assert!(root.contains("new-model-nobody…"), "{root}");
    assert!(!root.contains("new-model-nobody-knows"), "{root}");
    assert_eq!(root.lines().count(), 3 + 2, "stable height: {root}");
    assert_eq!(i.session.model.as_deref(), Some("claude-opus-5"));
    i.session.model = Some(String::new());
    let root = root_text(&layout(&i, 200, 40)).join("\n");
    assert!(root.contains("model:    unknown"), "{root}");
}

// ---------------------------------------------------------------- 18.6

#[test]
fn dotted_connector_ends_in_an_arrow_at_the_center_of_the_node_at_three_heights() {
    let (_tmp, _t, i) = deep_active();
    // Node heights: 3 (full, the border title carries the name) and 1 (mark); the
    // center falls on the middle line of one and on the only line of the other.
    for (stage, height) in [
        (Stage::Full, 3),
        (Stage::NoName, 3),
        (Stage::DescriptionOnly, 3),
        (Stage::Mark, 1),
    ] {
        let q = layout_with_stage(&i, 200, 60, Some(stage));
        assert_eq!(q.graph.nodes.len(), 5);
        for no in &q.graph.nodes {
            assert_eq!(no.area.height, height, "{stage:?}");
            let (x, y) = no.arrow;
            assert_eq!(x, no.area.x - 1, "{stage:?}: arrow column");
            assert_eq!(y, no.area.y + (height - 1) / 2, "{stage:?}: arrival line");
            assert_eq!(char_at(&q, x, y), Some('▶'), "{stage:?}");
            // The dash that reaches the arrow is dotted, and no continuous `─` line
            // is left in the connector gap.
            assert_eq!(char_at(&q, x - 1, y), Some('┈'), "{stage:?}");
            for dx in 1..=3u16 {
                assert_ne!(char_at(&q, x - dx, y), Some('─'), "{stage:?} dx={dx}");
            }
        }
    }
}

// ---------------------------------------------------------------- target finish

#[test]
fn single_child_connector_is_dot_dash_dash_arrow_and_the_arrow_sits_in_the_center() {
    let i = synthetic(&[common::synthetic::Spec::live(None, 0)]);
    let q = layout_with_stage(&i, 120, 40, Some(Stage::Full));
    let no = &q.graph.nodes[0];
    let (x, y) = no.arrow;
    assert_eq!(y, no.area.vertical_center());
    // Straight: the arrow arrives on the same line where the root (of odd height) exits.
    let root = q.graph.root.expect("root");
    assert_eq!(
        y,
        root.vertical_center(),
        "the single-child connector is straight"
    );
    let line = graph_lines(&q)[(y - graph_y(&q)) as usize].clone();
    let snippet: String = line
        .chars()
        .skip((x - graph_x(&q)) as usize - 3)
        .take(4)
        .collect();
    assert_eq!(snippet, "•┈┈▶", "{line}");
}

#[test]
fn passthrough_with_an_idle_session_stays_distinct_from_active_without_color() {
    use common::synthetic::{Spec, Status};
    let specs = [
        Spec {
            state: Status::Done,
            ..Spec::live(None, 0)
        },
        Spec::live(Some(0), 1),
    ];
    let mut i = synthetic(&specs);
    i.session.busy = false; // the active node keeps the moving glyph
    let q = layout_with_stage(&i, 160, 40, Some(Stage::Full));
    let by_shape = |f: Shape| {
        q.graph
            .nodes
            .iter()
            .find(|n| n.shape == f)
            .map(|n| text_of_node(&q, n))
            .expect("node")
    };
    let (active, passthrough) = (by_shape(Shape::Active), by_shape(Shape::Passthrough));
    // Smooth border and glyph on the active one; dotted, without glyph and with the state in text
    // on the passthrough: the difference does not depend on the glyph nor on the color, and rounded corners
    // on both.
    assert!(
        active[0].starts_with('╭') && active[0].contains('■'),
        "{active:?}"
    );
    assert!(
        active[1].starts_with('│') && active[1].contains(indicator(i.tick, true)),
        "{active:?}"
    );
    assert!(
        passthrough[0].starts_with('╭') && passthrough[0].contains('┄'),
        "{passthrough:?}"
    );
    assert!(
        !passthrough[1].contains('○') && !passthrough[1].contains(indicator(i.tick, true)),
        "{passthrough:?}"
    );
    assert!(passthrough[1].starts_with('┆'), "{passthrough:?}");
    assert!(passthrough[1].contains("done"), "{passthrough:?}");
    assert!(passthrough.last().expect("base").starts_with('╰'));
}
