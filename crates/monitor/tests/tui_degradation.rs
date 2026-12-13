//! Tasks 5.x: degradation by steps, cut that fits, last step,
//! hidden-count property and layout cost. All over synthetic trees in
//! memory and without a terminal.

mod common;

use common::synthetic::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::tui::frame::{Frame, Region, graphemes_with_width};
use monitor::tui::graph::{GAP, Shape, Stage, root_width};
use monitor::tui::layout::{Snapshot, View, layout, layout_with_stage};
use monitor::tui::theme::{Family, Role, Theme};
use monitor_domain::{AgentId, LogEntry, LogKind, Origin};
use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;
use ratatui::style::Color;
use std::time::{Duration, Instant};

fn graph_lines(q: &Frame) -> &[String] {
    &q.block(Region::Graph).expect("graph").lines
}

/// Screen column where the graph region starts (1: inside the border).
fn graph_x(q: &Frame) -> u16 {
    q.block(Region::Graph).expect("graph").area.x
}

fn graph_y(q: &Frame) -> u16 {
    q.block(Region::Graph).expect("graph").area.y
}

/// The `N` of the `+N ...` indicator on the last line of the graph.
fn indicator_number(q: &Frame) -> Option<usize> {
    let last = graph_lines(q).last()?;
    let more = last.find('+')?;
    let digits: String = last[more + 1..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Character that starts at cell `column` of the line (emoji and CJK take two).
fn char_in_cell(line: &str, column: usize) -> Option<char> {
    let mut x = 0;
    for (g, w) in graphemes_with_width(line) {
        if x == column {
            return g.chars().next();
        }
        x += w;
    }
    None
}

fn live_displayed(q: &Frame) -> usize {
    q.graph
        .nodes
        .iter()
        .filter(|n| n.shape == Shape::Active)
        .count()
}

// ---------------------------------------------------------------- 5.1

#[test]
fn step_advances_in_spec_order_and_hidden_only_after_the_last_step() {
    let i = snapshot(&fan(4, 8));
    assert_eq!(i.counts.running, 36);
    let mut previous: Vec<(u16, Stage, usize, bool)> = Vec::new();
    for height in (8..=200u16).rev() {
        let q = layout(&i, 200, height);
        if q.graph.nodes.is_empty() {
            continue; // one-line area: nothing fits, only root and indicator
        }
        previous.push((height, q.graph.stage, q.graph.hidden, q.graph.indicator));
    }
    // The step only advances (never goes back to a less degraded one) as the height falls.
    for pair in previous.windows(2) {
        assert!(
            pair[0].1 <= pair[1].1,
            "the step went back: height {} {:?} -> height {} {:?}",
            pair[0].0,
            pair[0].1,
            pair[1].0,
            pair[1].1
        );
    }
    // Summary (visible with --nocapture): first height of each step.
    for stage in Stage::ALL {
        let first = previous.iter().find(|a| a.1 == stage);
        println!("5.1 first height at {stage:?}: {first:?}");
    }
    let first = |e: Stage| previous.iter().position(|a| a.1 == e);
    // With the name in the border title, Full, NoName and DescriptionOnly have the same
    // height (3 lines per node): by height the least degraded wins the tie, and
    // lack of lines leads straight to the mark. NoName and DescriptionOnly come from
    // width (test below): the `None` here is that step never being chosen by
    // height, and not a result missing from the placer.
    let (complete, unnamed, mark) = (first(Stage::Full), first(Stage::NoName), first(Stage::Mark));
    assert_eq!(unnamed, None, "by height there is no intermediate step");
    assert_eq!(first(Stage::DescriptionOnly), None);
    assert!(complete < mark, "{complete:?} {mark:?}");
    assert!(complete == Some(0), "the tall screen fits the full nodes");
    // The name goes away before any agent is hidden: in the steps
    // before the last step nobody is hidden and there is no indicator.
    for (height, stage, hidden, indicator) in &previous {
        if *stage < Stage::Mark {
            assert_eq!(*hidden, 0, "height {height} at {stage:?} hid an agent");
            assert!(!indicator, "height {height} at {stage:?} with indicator");
        }
    }
    assert!(
        previous
            .iter()
            .any(|a| a.2 > 0 && a.1 == Stage::Mark && a.3),
        "the indicator appears after the last step"
    );
}

#[test]
fn step_advances_in_spec_order_when_the_width_shrinks() {
    let i = snapshot(&chain(3));
    let mut seen: Vec<Stage> = Vec::new();
    // Smallest width at which three columns fit (in the mark, the last step):
    //   root = max(inner_width / 3, 12), and each column asks for GAP (4) + 1 cell.
    //   Three columns: 3 * (4 + 1) = 15, plus the root of 12 = 27 inner cells.
    //   The outer border takes 2 columns and the inner breathing room 2 more: 27 + 4 = 31.
    // (Without a border the limit is 27; before the GAP of 4 cells, with a gap of 3, it was 24.)
    for width in (31..=200u16).rev() {
        let q = layout(&i, width, 40);
        assert_eq!(
            q.graph.hidden, 0,
            "width {width}: three columns fit in some step"
        );
        if seen.last() != Some(&q.graph.stage) {
            seen.push(q.graph.stage);
        }
    }
    println!("5.1 by width: {seen:?}");
    assert_eq!(
        seen,
        [
            Stage::Full,
            Stage::NoName,
            Stage::DescriptionOnly,
            Stage::Mark
        ]
    );
}

#[test]
fn never_coexist_in_the_node_at_full_size_and_hidden_indicator() {
    // Finding 10: "+4 active not shown" with full-size nodes.
    let shapes = [fan(4, 8), fan(1, 35), fan(36, 0), chain(6), fan(6, 5)];
    for specs in &shapes {
        let i = snapshot(specs);
        for width in [20u16, 40, 80, 120, 200] {
            for height in 5..=70u16 {
                let q = layout(&i, width, height);
                if q.graph.indicator && !q.graph.nodes.is_empty() {
                    assert_eq!(
                        q.graph.stage,
                        Stage::Mark,
                        "{width}x{height}: indicator with nodes at {:?}",
                        q.graph.stage
                    );
                }
                let text = q.text(Region::Graph);
                let with_indicator = indicator_number(&q).is_some();
                assert!(
                    !(with_indicator && text.contains("[ ■ ")),
                    "{width}x{height}: full node and indicator together:\n{text}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------- 5.2

#[test]
fn cut_fits_what_fits_instead_of_dropping_the_next_branch() {
    // P with 4 children and Q with 1: in 3 tree lines P, Q, c1, c2 and d fit.
    // Dropping the whole branch of whoever did not fit would hide Q's `d`.
    let mut specs = vec![Spec::live(None, 0), Spec::live(None, 1)];
    for n in 2..6 {
        specs.push(Spec::live(Some(0), n));
    }
    specs.push(Spec::live(Some(1), 6));
    let i = snapshot(&specs);
    let q = layout_with_stage(&i, 120, 13, Some(Stage::Mark));
    assert_eq!(q.block(Region::Graph).expect("graph").area.height, 4);
    assert_eq!(q.graph.hidden, 2, "only c3 and c4 are left out");
    assert_eq!(q.graph.free_lines, 0);
    assert_eq!(indicator_number(&q), Some(2));
    let ids: Vec<&str> = q.graph.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(ids.contains(&id(6).as_str()), "Q's child fit: {ids:?}");
    assert!(ids.contains(&id(3).as_str()) && !ids.contains(&id(5).as_str()));
}

/// How many running agents are missing from the frame.
fn real_hidden(q: &Frame) -> usize {
    q.graph.live_count - live_displayed(q)
}

#[test]
fn table_tree_larger_than_the_screen_narrow_terminal_and_more_agents_than_fit() {
    struct Case {
        name: &'static str,
        specs: Vec<Spec>,
        width: u16,
        height: u16,
    }
    let cases = [
        // Not even with the log at the four-line floor does the tree fit.
        Case {
            name: "Tree larger than the whole screen",
            specs: fan(1, 35),
            width: 120,
            height: 14,
        },
        // Width that does not fit all the columns.
        Case {
            name: "Narrow terminal",
            specs: chain(6),
            width: 30,
            height: 30,
        },
        // Agents beyond the area.
        Case {
            name: "More active agents than fit",
            specs: fan(4, 8),
            width: 160,
            height: 20,
        },
    ];
    for c in cases {
        let i = snapshot(&c.specs);
        let q = layout(&i, c.width, c.height);
        let n = real_hidden(&q);
        println!(
            "5.2 {}: {}x{} step={:?} hidden={n} columns={}/{}",
            c.name,
            c.width,
            c.height,
            q.graph.stage,
            q.graph.visible_columns,
            q.graph.total_columns
        );
        assert!(n > 0, "{}: the case must hide someone", c.name);
        assert_eq!(q.graph.hidden, n, "{}", c.name);
        assert_eq!(indicator_number(&q), Some(n), "{}: indicator N", c.name);
        assert!(!q.graph.nodes.is_empty(), "{}: tree stays visible", c.name);
        assert!(
            q.text(Region::Graph).contains("session ") || q.text(Region::Graph).contains("model:"),
            "{}: root visible",
            c.name
        );
        // Levels closest to the root: the displayed columns form a prefix 1..=m.
        let max = q.graph.nodes.iter().map(|n| n.column).max().unwrap_or(0);
        for column in 1..=max {
            assert!(
                q.graph.nodes.iter().any(|n| n.column == column),
                "{}: column {column} empty before {max}",
                c.name
            );
        }
    }
    // Narrow terminal: only the columns closest to the root, the rest counted.
    let q = layout(&snapshot(&chain(6)), 30, 30);
    let k = q.graph.visible_columns;
    assert!(k > 0 && k < 6);
    assert_eq!(q.graph.hidden, 6 - k);
    assert_eq!(q.graph.hidden_by_width, 6 - k);
    assert_eq!(q.graph.nodes.iter().map(|n| n.column).max(), Some(k));
}

// ---------------------------------------------------------------- 5.3

fn colored_theme() -> Theme {
    Theme {
        opus: Color::Rgb(1, 0, 0),
        sonnet: Color::Rgb(2, 0, 0),
        haiku: Color::Rgb(3, 0, 0),
        unknown: Color::Rgb(4, 0, 0),
        running: Color::Rgb(5, 0, 0),
        arrow: Color::Rgb(6, 0, 0),
        ..Theme::default()
    }
}

#[test]
fn last_step_markers_in_the_family_color_with_connectors_and_identification_in_the_log() {
    let models = [
        Some("claude-opus-5"),
        Some("claude-sonnet-4-5"),
        Some("claude-haiku-5-5"),
        None,
    ];
    let mut specs = fan(3, 5);
    for (n, s) in specs.iter_mut().enumerate() {
        s.model = models[n % 4].map(str::to_owned);
    }
    let mut i = snapshot(&specs);
    i.theme = colored_theme();
    i.log_entries = (0..3)
        .map(|k| LogEntry {
            timestamp: fixed_now(),
            seq: k as u64,
            origin: Origin::Subagent(AgentId::new(id(k * 6))),
            kind: LogKind::Tool,
            text: format!("work {k}"),
        })
        .collect();

    // Width at which only the mark fits in two columns: the last step comes alone.
    let q = layout(&i, 30, 30);
    assert_eq!(
        q.graph.stage,
        Stage::Mark,
        "candidates: {:?}",
        q.graph.candidates
    );
    assert_eq!(q.graph.hidden, 0);
    assert_eq!(q.graph.nodes.len(), 18);
    let y0 = graph_y(&q);
    for no in &q.graph.nodes {
        assert_eq!((no.area.width, no.area.height), (1, 1), "one-cell mark");
        let n: usize = no.id.as_str()[1..].parse().expect("index");
        let family = Family::from_model(specs[n].model.as_deref());
        let d = q
            .graph
            .highlights
            .iter()
            .find(|d| d.x == no.area.x && d.y == no.area.y && d.width == 1)
            .expect("mark highlight");
        assert_eq!(d.role, Role::Family(family), "{}", no.id.as_str());
        assert_eq!(d.color, i.theme.color(Role::Family(family)));
        // Without a box and without text: the cell is the glyph and the surroundings are only a connector.
        let line: Vec<char> = graph_lines(&q)[(no.area.y - y0) as usize].chars().collect();
        assert_eq!(
            line[(no.area.x - graph_x(&q)) as usize],
            '■',
            "mark of {}",
            no.id.as_str()
        );
        let root_w = q.graph.root.expect("root").width as usize;
        assert!(
            line[root_w..]
                .iter()
                .all(|c| " •─┈│┬┴┤├┼┌┐└┘▶■□".contains(*c)),
            "to the right of the root there is only a connector and mark: {line:?}"
        );
        // Entry connector present, with the highlighted arrow.
        assert_eq!(line[(no.arrow.0 - graph_x(&q)) as usize], '▶');
        assert!(
            q.graph
                .highlights
                .iter()
                .any(|d| d.role == Role::Arrow && (d.x, d.y) == no.arrow && d.bold)
        );
    }
    let graph = q.text(Region::Graph);
    for c in ['•', '┈', '▶', '┌', '├', '└'] {
        assert!(graph.contains(c), "connector {c:?} missing:\n{graph}");
    }
    // The identification continues in the log and the counts in the footer.
    let log = q.text(Region::Log);
    for k in 0..3 {
        // The log actor is the task description; in the synthetic data, `task <n> example`.
        assert!(
            log.contains(&format!("task {} example", k * 6)),
            "log without agent {k}:\n{log}"
        );
    }
    assert!(q.text(Region::Footer).contains("active 18"));
}

// ---------------------------------------------------------------- 5.4

#[derive(Debug, Clone)]
struct Generated {
    specs: Vec<Spec>,
    width: u16,
    height: u16,
}

fn generate_specs(seeds: &[(usize, u8, usize, u8)]) -> Vec<Spec> {
    let mut specs: Vec<Spec> = Vec::new();
    let mut depths: Vec<usize> = Vec::new();
    for (k, &(parent, state, size, model)) in seeds.iter().enumerate() {
        let choice = parent % (k + 1);
        let (parent, depth) = if choice == k || depths[choice] >= 8 {
            (None, 1)
        } else {
            (Some(choice), depths[choice] + 1)
        };
        let state = match state {
            0..=4 => Status::Live,
            5 | 6 => Status::Done,
            7 => Status::Interrupted,
            _ => Status::Unknown,
        };
        let mut description = format!("d{k} {}", "x".repeat(size));
        if size % 7 == 0 {
            description.push('😀');
        }
        specs.push(Spec {
            parent,
            state,
            description,
            kind: format!("t{k}"),
            model: [
                Some("claude-opus-5"),
                Some("claude-haiku-5"),
                None,
                Some("claude-sonnet-4"),
            ][model as usize % 4]
                .map(str::to_owned),
        });
        depths.push(depth);
    }
    specs
}

fn generator() -> impl Strategy<Value = Generated> {
    (
        proptest::collection::vec((0usize..1000, 0u8..9, 0usize..90, 0u8..4), 0..=60),
        0u16..=200,
        0u16..=60,
    )
        .prop_map(|(seeds, width, height)| Generated {
            specs: generate_specs(&seeds),
            width,
            height,
        })
}

fn depth(specs: &[Spec], mut k: usize) -> usize {
    let mut p = 1;
    while let Some(parent) = specs[k].parent {
        p += 1;
        k = parent;
    }
    p
}

/// Lines that the `displayed` set asks to be drawn: each subtree
/// takes `max(h, sum of the children)`. Reimplemented here on purpose, without using
/// the placer, to serve as an oracle for "there is no room for one more node".
fn lines_for(specs: &[Spec], displayed: &std::collections::BTreeSet<usize>, h: usize) -> usize {
    fn subtree(
        specs: &[Spec],
        displayed: &std::collections::BTreeSet<usize>,
        h: usize,
        no: usize,
    ) -> usize {
        let children: usize = displayed
            .iter()
            .filter(|&&f| specs[f].parent == Some(no))
            .map(|&f| subtree(specs, displayed, h, f))
            .sum();
        h.max(children)
    }
    displayed
        .iter()
        .filter(|&&n| specs[n].parent.is_none())
        .map(|&n| subtree(specs, displayed, h, n))
        .sum()
}

/// Checks, using only what is in the frame and in the input, properties (a), (b) and (c).
fn check_properties(g: &Generated) -> Result<(), TestCaseError> {
    let i = snapshot(&g.specs);
    let q = layout(&i, g.width, g.height);
    let info = &q.graph;
    let graph_h = q.block(Region::Graph).map_or(0, |b| b.area.height);
    let live_count: Vec<usize> = (0..g.specs.len())
        .filter(|&k| g.specs[k].state == Status::Live)
        .collect();

    // (c) The number of hidden ones is the real one, measured by what is left in the frame.
    let displayed: std::collections::BTreeSet<&str> = info
        .nodes
        .iter()
        .filter(|n| n.shape == Shape::Active)
        .map(|n| n.id.as_str())
        .collect();
    prop_assert_eq!(info.live_count, live_count.len());
    prop_assert_eq!(info.hidden, live_count.len() - displayed.len());
    // Only existing agents appear; no node overlaps another or leaves the block.
    let block = q.block(Region::Graph).expect("graph");
    for (a, na) in info.nodes.iter().enumerate() {
        prop_assert!(
            na.area.x + na.area.width <= g.width,
            "node beyond the width"
        );
        prop_assert!(
            na.area.y >= block.area.y
                && na.area.y + na.area.height <= block.area.y + block.area.height,
            "node outside the block"
        );
        for nb in &info.nodes[a + 1..] {
            let separated = na.area.x + na.area.width <= nb.area.x
                || nb.area.x + nb.area.width <= na.area.x
                || na.area.y + na.area.height <= nb.area.y
                || nb.area.y + nb.area.height <= na.area.y;
            prop_assert!(separated, "overlapping nodes");
        }
    }
    // Placing a node requires placing the path to it; a passthrough node is not left loose.
    for no in &info.nodes {
        let k: usize = no.id.as_str()[1..].parse().expect("index");
        prop_assert!(no.column <= info.visible_columns);
        prop_assert_eq!(depth(&g.specs, k), no.column);
        if let Some(parent) = g.specs[k].parent {
            prop_assert!(
                displayed.contains(id(parent).as_str())
                    || info.nodes.iter().any(|n| n.id.as_str() == id(parent)),
                "parent missing"
            );
        }
        if no.shape == Shape::Passthrough {
            let has_live_displayed = info.nodes.iter().any(|d| {
                d.shape == Shape::Active && {
                    let mut current = d.id.as_str()[1..].parse::<usize>().expect("index");
                    let mut matched = false;
                    while let Some(p) = g.specs[current].parent {
                        if p == k {
                            matched = true;
                            break;
                        }
                        current = p;
                    }
                    matched
                }
            });
            prop_assert!(
                has_live_displayed,
                "passthrough node without a running descendant"
            );
        }
    }

    // 4.6: the drawn box has exactly the height that the placer
    // reserved, fits in the region and does not touch another node's. If the border came in
    // as an estimate, the node would go past the region or invade its neighbor.
    if info.stage != Stage::Mark {
        let y0 = graph_y(&q);
        for no in &info.nodes {
            prop_assert_eq!(no.area.height, info.node_height);
            prop_assert!(
                no.area.y + no.area.height <= y0 + graph_h,
                "the node goes past the graph region"
            );
            let cell = |dx: u16, dy: u16| {
                graph_lines(&q)
                    .get(usize::from(no.area.y + dy - y0))
                    .and_then(|l| char_in_cell(l, usize::from(no.area.x + dx - graph_x(&q))))
            };
            let (r, b) = (no.area.width - 1, no.area.height - 1);
            prop_assert_eq!(
                (cell(0, 0), cell(r, 0), cell(0, b), cell(r, b)),
                (Some('╭'), Some('╮'), Some('╰'), Some('╯')),
                "box corners outside the reserved rectangle"
            );
        }
        for (a, ia) in info.nodes.iter().enumerate() {
            for ib in &info.nodes[a + 1..] {
                let (x, y) = (ia.area, ib.area);
                let separated = x.x + x.width <= y.x
                    || y.x + y.width <= x.x
                    || x.y + x.height <= y.y
                    || y.y + y.height <= x.y;
                prop_assert!(separated, "overlapping boxes: {x:?} and {y:?}");
            }
        }
    }

    // The ones hidden by width are exactly those in a column beyond the last that fits.
    let expected_by_width = live_count
        .iter()
        .filter(|&&k| depth(&g.specs, k) > info.visible_columns)
        .count();
    prop_assert_eq!(info.hidden_by_width, expected_by_width);

    // (a) If any running agent is hidden, there is no room for one more node.
    let hidden_by_height = info.hidden - info.hidden_by_width;
    let tree_height = usize::from(graph_h).saturating_sub(usize::from(info.indicator));
    let top = info.nodes.iter().map(|n| n.area.y).min();
    let base = info.nodes.iter().map(|n| n.area.y + n.area.height).max();
    let bus_lines = usize::from(info.wrap_columns > 1);
    let busy_ones = match (top, base) {
        (Some(t), Some(b)) => usize::from(b - t) + bus_lines,
        _ => 0,
    };
    prop_assert_eq!(
        usize::from(info.free_lines),
        tree_height.saturating_sub(busy_ones),
        "the declared free lines are the ones measured in the frame"
    );
    if hidden_by_height > 0 {
        // Oracle: adding any hidden agent (with the missing path up to
        // it) to what is displayed asks for more lines than the tree has.
        let placed: std::collections::BTreeSet<usize> = info
            .nodes
            .iter()
            .map(|n| n.id.as_str()[1..].parse().expect("index"))
            .collect();
        for &k in &live_count {
            if placed.contains(&k) || depth(&g.specs, k) > info.visible_columns {
                continue;
            }
            let mut with_it = placed.clone();
            let mut current = Some(k);
            while let Some(a) = current {
                with_it.insert(a);
                current = g.specs[a].parent;
            }
            let pede = lines_for(&g.specs, &with_it, usize::from(info.node_height));
            prop_assert!(
                pede > tree_height,
                "agent {k} would fit: {pede} lines for {tree_height} available"
            );
        }
        prop_assert!(
            info.free_lines < info.node_height,
            "{} hidden by height with {} free lines (node of {})",
            hidden_by_height,
            info.free_lines,
            info.node_height
        );
    }
    if info.hidden_by_width > 0 {
        // The border takes two columns: the placer worked at the inner width.
        let inner = q.block(Region::Graph).expect("graph").area.width;
        let root_w = root_width(usize::from(inner)) as u16;
        let used = root_w + (info.visible_columns as u16) * info.min_column;
        prop_assert!(
            inner.saturating_sub(used) < info.min_column,
            "hidden by width with {} cells to spare (column of {})",
            inner.saturating_sub(used),
            info.min_column
        );
        prop_assert!(info.min_column as usize > GAP);
    }

    // The indicator shows the real number when there is somewhere to write it. When there is not
    // (minimum width), the line is NOT reserved: never a blank line with a
    // hidden agent. Holds at any width, including the narrowest.
    if info.hidden > 0 && graph_h >= 1 {
        let inner = usize::from(q.block(Region::Graph).expect("graph").area.width);
        if info.indicator {
            prop_assert_eq!(indicator_number(&q), Some(info.hidden));
        } else {
            prop_assert!(
                !monitor::tui::graph::indicator_fits(inner, root_width(inner), info.hidden),
                "hidden without an indicator at width {inner} that fit `+N`"
            );
        }
    }
    if info.hidden == 0 {
        prop_assert!(!info.indicator);
    }
    // Never a full-size node together with the indicator.
    if info.indicator && !info.nodes.is_empty() {
        prop_assert_eq!(info.stage, Stage::Mark);
    }

    // (b) The chosen step hides at most what any other would hide;
    // on a tie the least degraded wins.
    for stage in Stage::ALL {
        let other = layout_with_stage(&i, g.width, g.height, Some(stage));
        prop_assert!(
            info.hidden <= other.graph.hidden,
            "{:?} hides {} and {:?} would hide {}",
            info.stage,
            info.hidden,
            stage,
            other.graph.hidden
        );
        // Tie without hidden ones: the least degraded wins. With hidden ones, the tie goes
        // to the mark (the spec only hides an agent after the last step).
        if stage < info.stage && info.hidden == 0 {
            prop_assert!(
                other.graph.hidden > 0,
                "{stage:?} is less degraded and also hides nobody"
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1024,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "proptest-regressions/degradation_property.txt"
        ))),
        ..ProptestConfig::default()
    })]

    #[test]
    fn degradation_property(g in generator()) {
        check_properties(&g)?;
    }
}

// ---------------------------------------------------------------- 5.5

#[test]
fn layout_cost_with_36_agents_and_tree_not_recomputed_between_frames() {
    // Here the snapshot comes out of the observer once and only the tick changes. In the real loop
    // (`tui/event_loop.rs`) each drawn frame calls `Snapshot::from_observer`, which
    // rebuilds the tree; what is proven below is only that `layout` does not rebuild it.
    let tmp = common::TempDir::new();
    let transcript = common::copy_session(&tmp, "session_deep");
    let (_, observer) = Observer::start(
        &transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    let before = monitor::observer::tree_builds();
    let mut i = Snapshot::from_observer(&observer, Theme::default(), View::default(), now(), None);
    assert_eq!(monitor::observer::tree_builds(), before + 1);

    let mut large = snapshot(&fan(4, 8));
    large.log_entries = i.log_entries.clone();
    const FRAMES: u32 = 1_000;
    let start = Instant::now();
    for t in 0..FRAMES {
        large.tick = u64::from(t);
        let q = layout(&large, 160, 50);
        std::hint::black_box(&q);
    }
    let us = start.elapsed().as_secs_f64() * 1e6 / f64::from(FRAMES);
    println!("layout_cost: {us:.1} µs per frame (36 agents, 160x50, {FRAMES} frames)");
    // Generous cap: the whole rendering budget is ~2.4% of a core at 4 frames/s.
    let cap = if cfg!(debug_assertions) {
        20_000.0
    } else {
        2_000.0
    };
    assert!(
        us < cap,
        "layout too expensive: {us:.1} µs per frame (cap {cap})"
    );

    // `layout` is a function of the snapshot: two frames over the same snapshot, only
    // with the tick changed, do not go through the observer. It proves nothing about the loop,
    // which rebuilds the tree on every drawn frame.
    i.tick = 1;
    let _ = layout(&i, 120, 40);
    i.tick = 2;
    let _ = layout(&i, 120, 40);
    assert_eq!(
        monitor::observer::tree_builds(),
        before + 1,
        "`layout` does not rebuild the tree: only `from_observer` does"
    );
}

// ---------------------------------------------------------------- finding F

/// At a narrow width the hidden indicator is either written, or the line is not
/// reserved: never a blank line with a hidden agent. Range that the old
/// `proptest` excluded (`width >= 8`).
#[test]
fn hidden_indicator_never_leaves_a_reserved_line_blank_at_narrow_width() {
    let i = snapshot(&fan(3, 6));
    for wide in 1..=14u16 {
        for alt in 4..=30u16 {
            let q = layout(&i, wide, alt);
            let g = &q.graph;
            if g.hidden == 0 {
                continue;
            }
            let inner = usize::from(q.block(Region::Graph).expect("graph").area.width);
            if g.indicator {
                let last = graph_lines(&q).last().expect("linha");
                assert!(last.contains('+'), "{wide}x{alt}: reserved line left blank");
                assert_eq!(indicator_number(&q), Some(g.hidden), "{wide}x{alt}");
            } else {
                assert!(
                    !monitor::tui::graph::indicator_fits(inner, root_width(inner), g.hidden),
                    "{wide}x{alt}: `+N` fit and was not written"
                );
            }
        }
    }
}

// ---------------------------------------------------------------- finding E

/// The highlight of the node structure is positioned by grapheme, like the `Grid`:
/// ZWJ emoji and tone modifier in the description do not shift the right border.
#[test]
fn border_highlight_does_not_shift_with_zwj_emoji_or_tone_modifier() {
    for description in [
        "👨\u{200d}👩\u{200d}👧 family",
        "👍🏽 cool",
        "a 👍🏽 b 👨\u{200d}👩\u{200d}👧 c",
    ] {
        let mut specs = vec![Spec::live(None, 0)];
        specs[0].description = description.to_owned();
        let i = snapshot(&specs);
        let q = layout(&i, 100, 20);
        let (x0, y0) = (usize::from(graph_x(&q)), usize::from(graph_y(&q)));
        // Every drawn `│` has to be covered by a structure highlight.
        let mut checked = 0;
        for (k, line) in graph_lines(&q).iter().enumerate() {
            let mut x = 0;
            for (g, w) in graphemes_with_width(line) {
                if g == "│" {
                    let (cx, cy) = ((x0 + x) as u16, (y0 + k) as u16);
                    assert!(
                        q.graph
                            .highlights
                            .iter()
                            .any(|d| d.y == cy && d.x <= cx && cx < d.x + d.width),
                        "`{description}`: border at {cx},{cy} without highlight: {line}"
                    );
                    checked += 1;
                }
                x += w;
            }
        }
        assert!(checked > 0, "`{description}`: no side border");
    }
}

/// The horizontal clipping of the drawing takes the offset `x` into account: with the block
/// starting at the right, nothing goes past the last usable column of the area (the width is
/// in cells per grapheme, including wide and multi-codepoint text).
#[test]
fn drawing_clips_the_shifted_write_at_the_last_usable_column_at_several_widths() {
    use monitor::tui::draw::draw_into_buffer;
    use monitor::tui::frame::{Block, Rectangle};
    use monitor::tui::graph::GraphInfo;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let texts = [
        "abcdefghijklmnopqrstuvwxyz0123456789",
        "世界世界世界世界世界世界世界世界世界",
        "a👩‍👩‍👧b🇧🇷cd👍🏽ef世g世h世i世j世k世l世m",
    ];
    for text in texts {
        for width in 4u16..=24 {
            for x in 0..width {
                // Buffer larger than the area: the excess would fall in a column outside it.
                let area = Rect::new(2, 1, width, 3);
                let mut buf = Buffer::empty(Rect::new(0, 0, width + 2 + 12, 6));
                let q = Frame {
                    width,
                    height: 3,
                    blocks: vec![Block {
                        region: Region::Log,
                        area: Rectangle {
                            x,
                            y: 0,
                            width,
                            height: 1,
                        },
                        lines: vec![text.to_string()],
                    }],
                    bands: vec![],
                    graph: GraphInfo::default(),
                    highlights: vec![],
                    outline: None,
                    outline_text: monitor::tui::frame::OutlineText::default(),
                    corner_logo: None,
                    text: Color::Reset,
                    background: Color::Reset,
                };
                draw_into_buffer(&mut buf, area, &q);
                for col in area.right()..buf.area.right() {
                    let symbol = buf[(col, 1)].symbol();
                    assert!(
                        symbol == " ",
                        "width {width}, x {x}, `{text}`: `{symbol}` in column {col}, \
                         beyond the last usable one ({})",
                        area.right() - 1
                    );
                }
            }
        }
    }
}
