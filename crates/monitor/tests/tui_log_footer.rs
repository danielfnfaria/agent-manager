//! Tasks 6.x (log panel), 7.x (legend and footer) and the title bar:
//! pure layout over snapshots, without a terminal and without touching `~/.claude`.

mod common;

use chrono::{DateTime, TimeZone, Utc};
use common::synthetic::{self, Spec, Status};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use monitor::summary::summarize;
use monitor::tui::frame::{Frame, Region, width_by_grapheme};
use monitor::tui::layout::{LogAnchor, Snapshot, View, group_thousands, layout};
use monitor::tui::swarm_art::CLAUDE_LEAD_PALETTE;
use monitor::tui::theme::{Family, Role, Theme};
use monitor_domain::{AgentId, LogEntry, LogKind, Origin};
use ratatui::style::Color;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn session_copy(name: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, name);
    (tmp, transcript)
}

fn observe(transcript: &Path) -> (monitor::polling::Poller, Observer) {
    Observer::start(
        transcript,
        Duration::from_millis(10),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer")
}

fn snapshot_of(o: &Observer) -> Snapshot {
    Snapshot::from_observer(o, Theme::default(), View::default(), now(), None)
}

fn instant(h: u32, m: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2030, 1, 1, h, m, s)
        .single()
        .expect("valid instant")
}

/// Lines of the region. In the log, only the entries: without the ruler at the top and without the
/// scrollbar column (which have their own tests, in 18.3 and 18.5).
fn lines(q: &Frame, r: Region) -> Vec<String> {
    let mut lines = q.block(r).expect("region").lines.clone();
    if r == Region::Log {
        if lines.first().is_some_and(|l| l.starts_with(RULER)) {
            lines.remove(0);
        }
        let bar = |l: &str| l.ends_with(['▓', '░']);
        if lines.iter().any(|l| bar(l)) {
            for l in &mut lines {
                l.pop();
                *l = l.trim_end().to_owned();
            }
        }
    }
    lines
}

const RULER: char = '┈';

fn entry(seq: u64, source: Origin, text: &str) -> LogEntry {
    LogEntry {
        timestamp: instant(10, 0, 0) + chrono::TimeDelta::seconds(seq as i64),
        seq,
        origin: source,
        kind: LogKind::Result,
        text: text.to_owned(),
    }
}

fn colored_theme() -> Theme {
    Theme {
        opus: Color::Rgb(1, 0, 0),
        sonnet: Color::Rgb(2, 0, 0),
        haiku: Color::Rgb(3, 0, 0),
        unknown: Color::Rgb(4, 0, 0),
        running: Color::Rgb(5, 0, 0),
        done: Color::Rgb(6, 0, 0),
        error: Color::Rgb(7, 0, 0),
        ..Theme::default()
    }
}

fn assistant_tool_line(ts: &str, name: &str, entry: &str) -> String {
    format!(
        r#"{{"type":"assistant","sessionId":"{SESSION}","timestamp":"{ts}","message":{{"id":"m-{name}","model":"claude-opus-5","content":[{{"type":"tool_use","id":"toolu_novo","name":"{name}","input":{entry}}}]}}}}"#
    ) + "\n"
}

// ------------------------------------------------------------ title

#[test]
fn title_abbreviates_the_id_and_brings_cwd_branch_and_transcript_version() {
    let (_tmp, transcript) = session_copy("session_deep");
    let (_, o) = observe(&transcript);
    let q = layout(&snapshot_of(&o), 120, 40);
    let title = q.text(Region::Title);
    assert!(title.contains("session 5e55105e  cwd "), "{title}");
    assert!(
        !title.contains(SESSION),
        "full id does not fit in the title"
    );
    assert!(title.contains("cwd /Users/dev/proj-demo"), "{title}");
    assert!(title.contains("branch main"), "{title}");
    assert!(title.contains("Claude Code 2.1.322"), "{title}");
}

#[test]
fn title_omits_the_missing_version_and_marks_cwd_and_branch_unknown() {
    let mut i = synthetic::snapshot(&[]);
    i.session.id = Some("afe407bf-1111-2222-3333-444455556666".into());
    let title = layout(&i, 120, 20).text(Region::Title);
    assert_eq!(
        title,
        "session afe407bf  cwd unknown  branch unknown  cpu unknown"
    );
    assert!(!title.contains("Claude Code"), "no invented version");
}

#[test]
fn title_shows_the_whole_cwd_and_sacrifices_version_and_branch_before_cutting_from_the_left() {
    let cwd = "/Users/danielfaria/work/self/projects/opencow";
    let mut i = synthetic::snapshot(&[]);
    i.session.directory = Some(cwd.into());
    i.session.git_branch = Some("HEAD".into());
    i.session.version = Some("2.1.329".into());
    let t = |wide: u16| layout(&i, wide, 20).text(Region::Title);
    // Wide: everything, whole cwd.
    let t0 = t(140);
    assert!(
        t0.contains(&format!("cwd {cwd}  branch HEAD  Claude Code 2.1.329")),
        "{t0}"
    );
    let complete = width_of(t0.trim_end());
    // A bit narrower: the version drops, whole cwd, branch and cpu remain.
    let without_version = t(complete as u16 - 4);
    assert!(
        without_version.contains(cwd) && !without_version.contains("Claude Code"),
        "{without_version}"
    );
    assert!(
        without_version.contains("branch HEAD") && without_version.ends_with("cpu unknown")
            || without_version.contains("cpu"),
        "{without_version}"
    );
    // Narrower: the branch drops, the cwd stays whole.
    let without_branch =
        t(width_of(&format!("session syntheti  cwd {cwd}  cpu unknown")) as u16 + 4);
    assert!(
        without_branch.contains(cwd) && !without_branch.contains("branch"),
        "{without_branch}"
    );
    assert!(without_branch.contains("cpu"), "{without_branch}");
    // Not even the cwd fits: it loses the beginning, with an ellipsis, and keeps the end.
    let narrow = t(60);
    assert!(narrow.contains("cwd …"), "{narrow}");
    assert!(narrow.contains("projects/opencow"), "{narrow}");
    assert!(!narrow.contains("/Users/danielfaria/work"), "{narrow}");
    assert!(narrow.contains("cpu"), "{narrow}");
    assert!(width_of(narrow.trim_end()) <= 60, "{narrow}");
}

fn width_of(s: &str) -> usize {
    s.chars().count()
}

// ------------------------------------------------------------ 6.1

#[test]
fn new_event_is_the_last_log_line_with_time_actor_and_summary_within_one_second() {
    let (_tmp, transcript) = session_copy("session_deep");
    let (mut poller, mut o) = observe(&transcript);
    let body = r#"{"type":"user","sessionId":"s","timestamp":"2030-01-01T12:34:56.000Z","message":{"role":"user","content":"draggable divider"}}"#;
    // An assistant turn gives the session a model (the fixture only has the agent's call).
    let turn = r#"{"type":"assistant","sessionId":"s","timestamp":"2030-01-01T12:34:00.000Z","message":{"id":"m1","model":"claude-opus-5","content":[{"type":"text","text":"ok"}]}}"#;
    append(&transcript, &format!("{turn}\n{body}\n"));
    let start = Instant::now();
    o.update(poller.poll().expect("poll"));
    let mut i = snapshot_of(&o);
    i.theme = colored_theme();
    let q = layout(&i, 120, 40);
    assert!(start.elapsed() < Duration::from_secs(1));
    let log = lines(&q, Region::Log);
    let last = log.last().expect("linha");
    // The turn (12:34:00) and the prompt (12:34:56) belong to the main one: the first brings
    // time and actor, and the second too (every entry shows both).
    let turn = &log[log.len() - 2];
    assert!(turn.starts_with("12:34:00  session  "), "{turn}");
    assert!(last.contains("draggable divider"), "{last}");
    assert!(last.starts_with("12:34:56  session  "), "{last}");
    // For Claude Code sessions, the `session` actor in the log matches the session card color.
    // +1: the dotted ruler takes the first line of the log block.
    let y = q.block(Region::Log).expect("log").area.y + log.len() as u16 - 1;
    assert!(q.highlights.iter().any(|d| d.y == y
        && d.role == Role::Family(Family::Opus)
        && d.color == CLAUDE_LEAD_PALETTE.accent));
    // Without a known platform, the `session` actor falls back to the model family's theme color.
    i.session.platform = None;
    let q_generic = layout(&i, 120, 40);
    let log_generic = lines(&q_generic, Region::Log);
    let y_generic =
        q_generic.block(Region::Log).expect("log").area.y + log_generic.len() as u16 - 1;
    assert!(q_generic.highlights.iter().any(|d| d.y == y_generic
        && d.role == Role::Family(Family::Opus)
        && d.color == Color::Rgb(1, 0, 0)));
}

#[test]
fn subagent_tool_produces_a_line_with_the_agent_as_actor_and_an_argument_preview() {
    let (_tmp, transcript) = session_copy("session_deep");
    let (mut poller, mut o) = observe(&transcript);
    append(
        &agent_transcript(&transcript, "a0000000000000002"),
        &assistant_tool_line(
            "2030-01-01T12:00:00.000Z",
            "Bash",
            r#"{"command":"ls -la /tmp"}"#,
        ),
    );
    o.update(poller.poll().expect("poll"));
    let q = layout(&snapshot_of(&o), 120, 40);
    let last = lines(&q, Region::Log).pop().expect("linha");
    assert!(
        last.starts_with("12:00:00  demo subagent task#0002  Bash  ls -la /tmp"),
        "{last}"
    );
}

// ------------------------------------------------------------ 6.4

/// Live agent with the given description and type (empty = without the field).
fn agent(n: usize, description: &str, kind: &str) -> Spec {
    Spec {
        description: description.to_owned(),
        kind: kind.to_owned(),
        ..Spec::live(None, n)
    }
}

fn line_actor(line: &str) -> String {
    // `time  actor  body`: the actor is the second field, separated by two spaces.
    line.split("  ").nth(1).expect("actor").to_owned()
}

fn agents_log(specs: &[Spec], sources: &[usize]) -> Snapshot {
    let mut i = synthetic::snapshot(specs);
    i.log_entries = sources
        .iter()
        .enumerate()
        .map(|(k, &n)| {
            entry(
                k as u64,
                Origin::Subagent(AgentId::new(synthetic::id(n))),
                "done",
            )
        })
        .collect();
    i
}

#[test]
fn actor_is_the_task_description_and_session_for_the_main_one() {
    let specs = [
        agent(0, "Update README and specs", "executor"),
        agent(1, "Review the branch diff", "executor"),
    ];
    let mut i = agents_log(&specs, &[0, 1]);
    i.log_entries.push(entry(2, Origin::Main, "turn"));
    let log = lines(&layout(&i, 100, 20), Region::Log);
    assert_eq!(line_actor(&log[0]), "Update README and specs");
    assert_eq!(line_actor(&log[1]), "Review the branch diff");
    assert_eq!(line_actor(&log[2]), "session");
}

#[test]
fn two_agents_with_the_same_description_fall_back_to_the_short_id_as_tiebreaker() {
    let specs = [
        agent(0, "Update README", "executor"),
        agent(1, "Update README", "executor"),
    ];
    let q = layout(&agents_log(&specs, &[0, 1]), 100, 20);
    let log = lines(&q, Region::Log);
    let (a, b) = (line_actor(&log[0]), line_actor(&log[1]));
    assert_eq!(
        (a.as_str(), b.as_str()),
        ("Update README#0000", "Update README#0001")
    );
    assert_ne!(
        a, b,
        "two agents with the same description must be distinguishable in the log"
    );

    // Next round: another agent arrives and the order of the events changes. The actor
    // of each one is the same, because it only depends on the description and on the `AgentId`; the one that
    // has its own description stays without a suffix.
    let more = [
        agent(0, "Update README", "executor"),
        agent(1, "Update README", "executor"),
        agent(2, "Another task", "executor"),
    ];
    let q2 = layout(&agents_log(&more, &[1, 2, 0]), 100, 20);
    let log2 = lines(&q2, Region::Log);
    assert_eq!(line_actor(&log2[0]), b);
    assert_eq!(line_actor(&log2[1]), "Another task");
    assert_eq!(line_actor(&log2[2]), a);
}

#[test]
fn agent_without_description_falls_back_to_the_type_and_without_type_to_the_short_id() {
    let specs = [
        agent(0, "", "revisor"),
        agent(1, "", ""),
        agent(2, "  ", "revisor"),
    ];
    let q = layout(&agents_log(&specs, &[0, 1, 2]), 100, 20);
    let log = lines(&q, Region::Log);
    // Same type, without description: the tiebreaker also applies to the type.
    assert_eq!(line_actor(&log[0]), "revisor#0000");
    // Without description and without type: the short identifier, nothing invented.
    assert_eq!(line_actor(&log[1]), "0001");
    assert_eq!(line_actor(&log[2]), "revisor#0002");
    // A single agent without a description uses the plain type.
    let q = layout(&agents_log(&[agent(0, "", "revisor")], &[0]), 100, 20);
    assert_eq!(line_actor(&lines(&q, Region::Log)[0]), "revisor");
}

#[test]
fn description_equal_to_session_does_not_pass_for_the_main_one() {
    let specs = [agent(0, "session", "executor")];
    let mut i = agents_log(&specs, &[0]);
    i.log_entries.push(entry(1, Origin::Main, "turn"));
    let log = lines(&layout(&i, 100, 20), Region::Log);
    assert_eq!(line_actor(&log[0]), "session#0000");
    assert_eq!(line_actor(&log[1]), "session");
}

#[test]
fn actor_cut_by_cells_does_not_lose_the_identifier() {
    let descriptions = [
        "a-task-with-a-description-that-is-quite-long".to_owned(),
        "日本語のエージェントの種類がとても長い名前".to_owned(),
        "🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉".to_owned(),
    ];
    for d in &descriptions {
        let specs = [agent(0, d, "executor"), agent(1, d, "executor")];
        let q = layout(&agents_log(&specs, &[0, 1]), 100, 20);
        let log = lines(&q, Region::Log);
        let (a, b) = (line_actor(&log[0]), line_actor(&log[1]));
        assert!(a.ends_with("#0000") && b.ends_with("#0001"), "{a} {b}");
        assert!(
            a.contains('…'),
            "the long description should have been abbreviated: {a}"
        );
        assert!(width_by_grapheme(&a) <= 24, "{a}");
        assert_ne!(a, b);
    }
}

// ------------------------------------------------------------ 6.2

#[test]
fn long_result_becomes_one_line_with_the_size_omitted() {
    let (_tmp, transcript) = session_copy("session_deep");
    let (mut poller, mut o) = observe(&transcript);
    let body = format!("{}\\n{}", "a".repeat(2_500), "b ".repeat(1_250));
    append(
        &transcript,
        &format!(
            "{}\n",
            r#"{"type":"user","sessionId":"s","timestamp":"2030-01-01T12:00:00.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"@@"}]}}"#
                .replace("@@", &body)
        ),
    );
    o.update(poller.poll().expect("poll"));
    let q = layout(&snapshot_of(&o), 100, 40);
    for b in &q.blocks {
        assert!(b.lines.iter().all(|l| !l.contains('\n')), "{:?}", b.region);
    }
    let last = lines(&q, Region::Log).pop().expect("linha");
    assert!(last.ends_with(" (+4920 chars)"), "{last}");
    assert!(!q.total_text().contains(&"a".repeat(100)));
}

fn log_with(text: &str) -> Snapshot {
    let mut i = synthetic::snapshot(&[]);
    i.log_entries = vec![entry(0, Origin::Main, text)];
    i
}

#[test]
fn omitted_size_survives_the_cut_at_every_width_and_with_emoji_and_cjk() {
    let bodies = [
        "keyword ".repeat(500),
        "日本語の文章🎉 ".repeat(200),
        "é".repeat(900),
    ];
    for body in &bodies {
        let summary = summarize(body);
        let n = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let omitted = n.chars().count() - 80;
        let expected = format!(" (+{omitted} chars)");
        let i = log_with(&summary);
        // From the minimum width at which the time, the actor and the suffix still fit, up to the slack.
        for wide in 24..=140u16 {
            let q = layout(&i, wide, 12);
            let log = lines(&q, Region::Log);
            let line = log.last().expect("linha do log");
            assert!(
                width_by_grapheme(line) <= wide as usize,
                "overflows the border at {wide}: {line}"
            );
            assert!(
                line.ends_with(&expected),
                "the omitted size vanished at width {wide}: {line:?}"
            );
        }
    }
}

#[test]
fn extreme_cut_still_never_overflows_nor_loses_the_indicator_when_it_fits() {
    let i = log_with(&summarize(&"x".repeat(900)));
    for wide in 1..24u16 {
        let q = layout(&i, wide, 12);
        for b in &q.blocks {
            for l in &b.lines {
                assert!(width_by_grapheme(l) <= wide as usize, "{wide}: {l}");
            }
        }
    }
    // " (+820 chars)" has 13 cells: from 14 inner cells on the suffix is whole.
    let q = layout(&i, 18, 12); // 18 minus border and breathing room: 14 cells
    assert!(lines(&q, Region::Log)[0].ends_with("(+820 chars)"));
}

// ------------------------------------------------------------ 6.3

#[test]
fn paused_scrolling_does_not_move_the_window_and_resuming_goes_back_to_the_end() {
    let mut i = synthetic::snapshot(&[]);
    i.log_entries = (0..10)
        .map(|k| entry(k, Origin::Main, &format!("event {k}")))
        .collect();
    let q_before = layout(&i, 100, 14);
    assert!(q_before.text(Region::Log).contains("event 9"));
    assert!(!q_before.text(Region::Footer).contains("paused"));

    i.view = View::default().pause(i.current_anchor());
    i.log_entries
        .extend((10..60).map(|k| entry(k, Origin::Main, &format!("event {k}"))));
    let q = layout(&i, 100, 14);
    // The entries in view, without the scrollbar column: it measures the
    // position in the whole log, which grew below the window (18.5).
    assert_eq!(lines(&q, Region::Log), lines(&q_before, Region::Log));
    assert!(!q.text(Region::Log).contains("event 10"));
    let footer = q.text(Region::Footer);
    assert!(footer.contains("scroll paused (+50 new)"), "{footer}");

    i.view = i.view.resume();
    let q = layout(&i, 100, 14);
    let log = lines(&q, Region::Log);
    assert!(log.last().expect("line").ends_with("event 59"));
    assert!(!q.text(Region::Footer).contains("paused"));
}

#[test]
fn pausing_with_an_empty_log_keeps_the_window_empty_until_resumed() {
    let mut i = synthetic::snapshot(&[]);
    i.view = View::default().pause(i.current_anchor());
    i.log_entries = vec![entry(0, Origin::Main, "novo")];
    let q = layout(&i, 100, 14);
    assert!(!q.text(Region::Log).contains("novo"));
    assert!(q.text(Region::Footer).contains("(+1 new)"));
}

// ------------------------------------------------------------ 7.1

fn spec(state: Status, model: &str, n: usize) -> Spec {
    Spec {
        state,
        model: Some(model.to_owned()),
        ..Spec::live(None, n)
    }
}

#[test]
fn footer_has_ruler_aggregate_state_grouped_tokens_and_unrecognized() {
    let mut specs: Vec<Spec> = (0..2)
        .map(|n| spec(Status::Live, "claude-opus-5", n))
        .collect();
    specs.extend((2..7).map(|n| spec(Status::Done, "claude-opus-5", n)));
    specs.push(spec(Status::Interrupted, "claude-opus-5", 7));
    let mut i = synthetic::snapshot(&specs);
    i.tokens.input = 346_000_000;
    i.tokens.output = 395_000;
    i.tokens.cache_read = 342;
    i.unrecognized = 3;
    let q = layout(&i, 140, 30);
    let footer = lines(&q, Region::Footer);
    assert_eq!(
        footer.len(),
        1,
        "only the status bar, without its own ruler"
    );
    assert_eq!(
        footer[0],
        "active 2 · done 5 · stopped 1 │ ● busy │ tokens 346,395,342 │ unrecognized lines 3"
    );
    // The footer has no ruler of its own: the dotted one (18.3) opens the log panel and
    // separates it from what comes above; the footer sits right below the log.
    let log_block = q.block(Region::Log).expect("log");
    let ruler = &log_block.lines[0];
    assert!(ruler.chars().all(|c| c == RULER), "ruler: {ruler}");
    assert_eq!(ruler.chars().count(), 136, "inner width");
    let log = log_block.area;
    assert_eq!(
        q.block(Region::Footer).expect("footer").area.y,
        log.y + log.height
    );
}

/// Foreground color, in the drawn buffer, of the first cell of the `snippet`
/// inside the footer.
fn footer_snippet_color(q: &Frame, snippet: &str) -> Color {
    let block = q.block(Region::Footer).expect("footer");
    let area = ratatui::layout::Rect::new(0, 0, 140, 30);
    let mut buf = ratatui::buffer::Buffer::empty(area);
    monitor::tui::draw::draw_into_buffer(&mut buf, area, q);
    let line = &block.lines[0];
    let column = line[..line.find(snippet).expect("snippet in the footer")]
        .chars()
        .count() as u16;
    buf[(block.area.x + column, block.area.y)].fg
}

#[test]
fn zero_count_in_the_footer_uses_the_neutral_color_and_only_positive_uses_the_role() {
    let theme = colored_theme();
    // All zero: none of the three counts gets a role color.
    let mut zero = synthetic::snapshot(&[]);
    zero.theme = theme.clone();
    let q = layout(&zero, 140, 30);
    for snippet in ["active 0", "done 0", "stopped 0"] {
        assert_eq!(
            footer_snippet_color(&q, snippet),
            // Neutral in the status bar: the bar's light foreground, not the `Reset`.
            theme.bar_text,
            "{snippet} must be neutral"
        );
    }
    // All positive: each one with the color of its role.
    let specs = [
        spec(Status::Live, "claude-opus-5", 0),
        spec(Status::Done, "claude-opus-5", 1),
        spec(Status::Interrupted, "claude-opus-5", 2),
    ];
    let mut i = synthetic::snapshot(&specs);
    i.theme = theme.clone();
    let q = layout(&i, 140, 30);
    for (snippet, role) in [
        ("active 1", Role::Running),
        ("done 1", Role::Done),
        ("stopped 1", Role::Error),
    ] {
        assert_eq!(
            footer_snippet_color(&q, snippet),
            theme.color(role),
            "{snippet}"
        );
    }
    assert_ne!(theme.color(Role::Error), theme.text);
}

#[test]
fn idle_session_says_idle_in_text() {
    let mut i = synthetic::snapshot(&[]);
    i.session.busy = false;
    assert!(layout(&i, 120, 20).text(Region::Footer).contains("○ idle"));
}

#[test]
fn completed_ones_stay_counted_with_only_the_root_in_the_tree() {
    let specs: Vec<Spec> = (0..4)
        .map(|n| spec(Status::Done, "claude-opus-5", n))
        .collect();
    let q = layout(&synthetic::snapshot(&specs), 120, 30);
    assert!(q.text(Region::Footer).contains("done 4"));
    assert!(q.graph.nodes.is_empty());
    assert!(q.text(Region::Graph).contains("no agents running"));
}

#[test]
fn frame_without_an_input_field_or_command_line() {
    let q = layout(&synthetic::snapshot(&[]), 120, 30);
    let footer = lines(&q, Region::Footer);
    assert_eq!(footer.len(), 1);
    for l in q.blocks.iter().flat_map(|b| b.lines.iter()) {
        let t = l.trim_start();
        assert!(
            !t.starts_with('>') && !t.starts_with('$') && !t.contains("claude --"),
            "{l}"
        );
    }
}

#[test]
fn group_thousands_table() {
    for (n, s) in [
        (0, "0"),
        (999, "999"),
        (1_000, "1,000"),
        (12_345, "12,345"),
        (346_395_342, "346,395,342"),
        (u64::MAX, "18,446,744,073,709,551,615"),
    ] {
        assert_eq!(group_thousands(n), s);
    }
}

// ------------------------------------------------------------ 7.2

fn region_of(q: &Frame, y: u16) -> Region {
    q.blocks
        .iter()
        .find(|b| y >= b.area.y && y < b.area.y + b.area.height)
        .expect("region")
        .region
}

#[test]
fn legend_matches_the_graph_and_the_log_and_absent_family_does_not_appear() {
    let specs = vec![
        spec(Status::Live, "claude-opus-5", 0),
        spec(Status::Live, "claude-sonnet-4-5", 1),
    ];
    let mut i = synthetic::snapshot(&specs);
    i.theme = colored_theme();
    // Log actor: one agent from each family.
    i.log_entries = vec![
        entry(0, Origin::Subagent(AgentId::new(synthetic::id(0))), "a"),
        entry(1, Origin::Subagent(AgentId::new(synthetic::id(1))), "b"),
    ];
    let q = layout(&i, 120, 30);
    let legend = q.text(Region::Legend);
    assert_eq!(legend, "■ opus   ■ sonnet");
    assert!(!legend.contains("haiku"));
    for (family, color) in [
        (Family::Opus, Color::Rgb(1, 0, 0)),
        (Family::Sonnet, Color::Rgb(2, 0, 0)),
    ] {
        let regions: Vec<Region> = q
            .all_highlights()
            .filter(|d| d.role == Role::Family(family))
            .inspect(|d| assert_eq!(d.color, color, "{family:?}"))
            .map(|d| region_of(&q, d.y))
            .collect();
        for r in [Region::Legend, Region::Graph, Region::Log] {
            assert!(regions.contains(&r), "{family:?} without color in {r:?}");
        }
    }
}

#[test]
fn legend_without_any_model_says_so_in_text() {
    let mut i = synthetic::snapshot(&[]);
    i.session.model = None;
    assert_eq!(layout(&i, 100, 20).text(Region::Legend), "no model in use");
}

// ------------------------------------------------------------ 7.3

fn equivalent_text(q: &Frame, role: Role) -> bool {
    let t = q.total_text();
    match role {
        Role::Family(Family::Opus) => t.contains("opus"),
        Role::Family(Family::Sonnet) => t.contains("sonnet"),
        Role::Family(Family::Haiku) => t.contains("haiku"),
        Role::Family(Family::GeminiPro) => t.contains("gemini-pro"),
        Role::Family(Family::GeminiFlash) => t.contains("gemini-flash"),
        Role::Family(Family::Gemini) => t.contains("gemini"),
        Role::Family(Family::Unknown) => t.contains("unknown"),
        Role::Running => t.contains("active") && (t.contains("busy") || t.contains("idle")),
        Role::Done => t.contains("done"),
        Role::Error => t.contains("stopped"),
        // Border and connector tip carry no meaning.
        Role::Border | Role::Arrow => true,
        // The session box identifies itself by the title and the effort by the label;
        // dimming only lowers text that is already written.
        Role::Session => t.contains("session"),
        Role::Effort => t.contains("effort"),
        Role::Dim => true,
    }
}

#[test]
fn color_is_never_the_only_carrier_and_without_color_the_text_is_identical() {
    let mut specs = vec![
        spec(Status::Live, "claude-opus-5", 0),
        spec(Status::Live, "claude-sonnet-4-5", 1),
        spec(Status::Live, "claude-haiku-5-5", 2),
        spec(Status::Done, "claude-opus-5", 3),
        spec(Status::Interrupted, "claude-sonnet-4-5", 4),
    ];
    specs.push(Spec {
        model: None,
        ..Spec::live(None, 5)
    });
    let mut i = synthetic::snapshot(&specs);
    i.log_entries = (0..6)
        .map(|k| {
            entry(
                k,
                Origin::Subagent(AgentId::new(synthetic::id(k as usize))),
                "x",
            )
        })
        .collect();
    i.theme = colored_theme();
    let colored = layout(&i, 120, 30);
    assert!(colored.all_highlights().count() > 0);
    for d in colored.all_highlights() {
        assert!(
            equivalent_text(&colored, d.role),
            "{:?} exists only in color",
            d.role
        );
    }
    // NO_COLOR: without any highlight (and with the default theme), the text is the same.
    let mut pure = layout(
        &{
            let mut p = i.clone();
            p.theme = Theme::default();
            p
        },
        120,
        30,
    );
    pure.highlights.clear();
    pure.graph.highlights.clear();
    assert_eq!(pure.total_text(), colored.total_text());
    for t in ["opus", "sonnet", "haiku", "busy", "done 1", "stopped 1"] {
        assert!(pure.total_text().contains(t), "{t}");
    }
}

// ------------------------------------------------------------ 18.3 e 18.5

/// Log with `n` entries, on a screen of `height` lines.
fn screen_with_log(n: u64, wide: u16, height: u16) -> Frame {
    let mut i = synthetic::snapshot(&[]);
    i.log_entries = (0..n)
        .map(|k| entry(k, Origin::Main, &format!("event {k}")))
        .collect();
    layout(&i, wide, height)
}

#[test]
fn dotted_ruler_separates_the_graph_from_the_log_and_fills_the_width() {
    for wide in [40u16, 80, 120] {
        let q = screen_with_log(5, wide, 24);
        let log = q.block(Region::Log).expect("log");
        let ruler = &log.lines[0];
        assert!(ruler.chars().all(|c| c == RULER), "{wide}: {ruler}");
        // Inner width: the border (18.8) takes two columns.
        assert_eq!(width_by_grapheme(ruler), wide as usize - 4);
        // Right below the graph and above the first entry.
        let graph = q.block(Region::Graph).expect("graph").area;
        assert_eq!(log.area.y, graph.y + graph.height);
        assert!(log.lines[1].contains("event"), "{:?}", log.lines);
        // Colored like the border, on the ruler line.
        assert!(q.highlights.iter().any(|d| d.y == log.area.y
            && d.role == Role::Border
            && d.x == 2
            && d.width == wide - 4));
    }
}

#[test]
fn scrollbar_stays_in_the_right_column_without_invading_the_text() {
    for height in [14u16, 20, 30] {
        let q = screen_with_log(200, 100, height);
        let log = q.block(Region::Log).expect("log");
        let entries = &log.lines[1..];
        assert!(!entries.is_empty());
        for l in entries {
            assert_eq!(width_by_grapheme(l), 96, "{height}: {l:?}");
            assert!(l.ends_with(['▓', '░']), "{height}: {l:?}");
            // The text does not touch the bar column.
            let text: String = l.chars().take(95).collect();
            assert!(!text.contains(['▓', '░']), "{height}: {l:?}");
        }
        // Window at the end of the log: the `▓` cursor is at the bottom, and the proportion is
        // small (few lines out of many).
        let bar: String = entries.iter().map(|l| l.chars().last().unwrap()).collect();
        assert!(
            bar.ends_with('▓') && bar.starts_with('░'),
            "{height}: {bar}"
        );
        assert!(bar.matches('▓').count() < entries.len() / 2, "{bar}");
    }
}

#[test]
fn scrollbar_disappears_when_everything_fits() {
    for height in [14u16, 20, 30] {
        let q = screen_with_log(3, 100, height);
        for l in &q.block(Region::Log).expect("log").lines {
            assert!(!l.contains(['▓', '░']), "{height}: {l:?}");
        }
    }
}

/// The scrollbar column, from top to bottom (without the ruler line).
fn bar_column(q: &Frame) -> String {
    q.block(Region::Log).expect("log").lines[1..]
        .iter()
        .map(|l| l.chars().last().expect("bar cell"))
        .collect()
}

/// Anchor at the entry of index `k`: it is where the pause holds the reading.
fn anchor_at(i: &Snapshot, k: usize) -> Option<LogAnchor> {
    i.log_entries.get(k).map(|e| LogAnchor {
        moment: e.timestamp,
        seq: e.seq,
    })
}

#[test]
fn scrollbar_moves_the_thumb_up_when_the_reader_scrolls_up() {
    let mut i = synthetic::snapshot(&[]);
    i.log_entries = (0..400)
        .map(|k| entry(k, Origin::Main, &format!("event {k}")))
        .collect();
    let top_of = |b: &str| b.find('▓').expect("thumb on the bar");

    // Stuck to the end of the log: the thumb touches the bottom.
    let end = bar_column(&layout(&i, 100, 20));
    assert!(end.ends_with('▓'), "stuck to the end: {end}");

    // Scrolled up (paused in the middle of the log): the top of the thumb WENT UP.
    i.view = View::default().pause(anchor_at(&i, 200));
    let middle = bar_column(&layout(&i, 100, 20));
    assert!(
        top_of(&middle) < top_of(&end),
        "middle={middle} end={end}: the thumb did not go up"
    );

    // At the first entry: the thumb touches the top.
    i.view = View::default().pause(anchor_at(&i, 0));
    let start = bar_column(&layout(&i, 100, 20));
    assert!(start.starts_with('▓'), "at the start: {start}");
    assert!(
        top_of(&start) < top_of(&middle),
        "start={start} middle={middle}"
    );
}

#[test]
fn paused_scrollbar_shows_the_frozen_position() {
    let mut i = synthetic::snapshot(&[]);
    i.log_entries = (0..100)
        .map(|k| entry(k, Origin::Main, &format!("event {k}")))
        .collect();
    i.view = View::default().pause(i.current_anchor());
    let q_before = layout(&i, 100, 20);
    let before = lines(&q_before, Region::Log);
    let bar_before = bar_column(&q_before);
    i.log_entries
        .extend((100..400).map(|k| entry(k, Origin::Main, &format!("event {k}"))));
    let q_after = layout(&i, 100, 20);
    // The text window stays frozen at the position where the pause held it.
    assert_eq!(before, lines(&q_after, Region::Log), "paused: window");
    // The bar shows that same position in the whole log: since the log grew
    // below it, the thumb no longer touches the bottom and goes up.
    let bar_after = bar_column(&q_after);
    let top_of = |b: &str| b.find('▓').expect("thumb on the bar");
    assert!(bar_before.ends_with('▓'), "antes: {bar_before}");
    assert!(
        !bar_after.ends_with('▓'),
        "after: {bar_after}: the reading is no longer at the end of the log"
    );
    assert!(
        top_of(&bar_after) < top_of(&bar_before),
        "before={bar_before} after={bar_after}"
    );
}

// ------------------------------------------------------------ log in columns (target)

fn entry_of(seq: u64, source: Origin, kind: LogKind, text: &str) -> LogEntry {
    LogEntry {
        kind,
        ..entry(seq, source, text)
    }
}

#[test]
fn log_aligns_actor_and_tool_in_columns_and_highlights_the_tool() {
    let specs = [
        agent(0, "Update README and specs", "executor"),
        agent(1, "Review", "revisor"),
    ];
    let mut i = synthetic::snapshot(&specs);
    let a = |n| Origin::Subagent(AgentId::new(synthetic::id(n)));
    i.log_entries = vec![
        entry_of(0, a(0), LogKind::Tool, "Edit /tmp/x.md"),
        entry_of(1, a(1), LogKind::Tool, "WebFetch https://example"),
        entry_of(2, Origin::Main, LogKind::TurnEnd, "end of turn"),
        entry_of(
            3,
            a(0),
            LogKind::Tool,
            &format!("Read /tmp/{}", summarize(&"y".repeat(900))),
        ),
    ];
    let q = layout(&i, 100, 20);
    let log = lines(&q, Region::Log);
    // Actor in a column: the tool starts at the same column on every tool line.
    // Position in cells (characters), not in bytes.
    let col = |l: &str, p: &str| l.find(p).map(|b| l[..b].chars().count());
    let columns: Vec<usize> = [(0, "Edit"), (1, "WebFetch"), (3, "Read")]
        .iter()
        .map(|(k, f)| col(&log[*k], f).expect(f))
        .collect();
    assert!(
        columns.windows(2).all(|p| p[0] == p[1]),
        "{columns:?}: {log:?}"
    );
    // The arguments also line up with each other (tool in its own column).
    let args: Vec<usize> = [(0, "/tmp/x"), (1, "https"), (3, "/tmp/y")]
        .iter()
        .map(|(k, f)| col(&log[*k], f).expect(f))
        .collect();
    assert!(args.windows(2).all(|p| p[0] == p[1]), "{args:?}: {log:?}");
    // What is not a tool starts at the tool column, without its own field.
    assert_eq!(col(&log[2], "end of turn"), Some(columns[0]), "{log:?}");
    // The tool name is a snippet highlighted separately.
    let y = q.block(Region::Log).expect("log").area.y + 1; // +1: the ruler
    let d = q
        .highlights
        .iter()
        .find(|d| d.y == y && d.role == Role::Arrow)
        .expect("tool highlight");
    assert_eq!(
        d.x as usize,
        columns[0] + 2,
        "+2: the border and the breathing room"
    );
    assert_eq!(d.width, 4, "only `Edit`");
    // The omitted size survives the cut, at narrow widths too.
    for wide in [40u16, 50, 100] {
        let q = layout(&i, wide, 20);
        let last = lines(&q, Region::Log).pop().expect("linha");
        assert!(last.ends_with("(+820 chars)"), "{wide}: {last}");
        assert!(width_by_grapheme(&last) <= wide as usize);
    }
}

// ------------------------------------------------------------ repeated actor (continuation)

fn log_of(sources: &[Origin], height: u16) -> Vec<String> {
    let mut i = synthetic::snapshot(&[
        agent(0, "Update README and specs", "executor"),
        agent(1, "Review the diff", "revisor"),
    ]);
    i.log_entries = sources
        .iter()
        .enumerate()
        .map(|(k, o)| entry(k as u64, o.clone(), &format!("content {k}")))
        .collect();
    lines(&layout(&i, 100, height), Region::Log)
}

#[test]
fn every_entry_shows_time_and_actor_even_when_repeated() {
    let a = |n| Origin::Subagent(AgentId::new(synthetic::id(n)));
    let log = log_of(&[a(0), a(0), a(1), a(0)], 20);
    for (k, l) in log.iter().take(4).enumerate() {
        assert!(l.starts_with("10:00:0"), "{k}: {log:?}");
    }
    assert!(
        log[1].contains("Update README and specs  content 1"),
        "{log:?}"
    );
    assert!(log[2].contains("Review the diff"), "{log:?}");
}
