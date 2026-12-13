//! Tasks 13.1 and 13.2: the single loop, without a terminal. Virtual clock,
//! `TestBackend` and fixtures always copied to a temporary directory.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::tui::cpu_meter::Meter;
use monitor::tui::event_loop::{Environment, Outcome, Parameters, run};
use monitor::tui::keys::{Input as Touch, Key};
use monitor::tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

/// What happens at each virtual instant.
enum Step {
    Touch(Touch),
    /// Appends a line to the transcript (an external writer).
    Append(String),
}

/// Virtual clock: `wait` advances time up to the next step of the script
/// or up to the deadline, whichever comes first. Without really sleeping.
struct Virtual {
    now: Duration,
    base: DateTime<Utc>,
    script: VecDeque<(Duration, Step)>,
    transcript: std::path::PathBuf,
}

impl Virtual {
    fn new(transcript: &Path, script: Vec<(u64, Step)>) -> Self {
        Self {
            now: Duration::ZERO,
            base: monitor::observer::now(),
            script: script
                .into_iter()
                .map(|(ms, p)| (Duration::from_millis(ms), p))
                .collect(),
            transcript: transcript.to_owned(),
        }
    }
}

impl Environment for Virtual {
    fn now(&self) -> Duration {
        self.now
    }

    fn now_utc(&self) -> DateTime<Utc> {
        self.base + self.now
    }

    fn wait(&mut self, limit: Duration) -> io::Result<Option<Touch>> {
        assert!(
            self.now < Duration::from_secs(3_600),
            "the script never ended the loop"
        );
        let deadline = self.now + limit;
        match self.script.front() {
            Some((when, _)) if *when <= deadline => {
                let (when, step) = self.script.pop_front().expect("there is a step");
                self.now = self.now.max(when);
                match step {
                    Step::Touch(t) => Ok(Some(t)),
                    Step::Append(text) => {
                        append(&self.transcript, &text);
                        Ok(None)
                    }
                }
            }
            _ => {
                self.now = deadline;
                Ok(None)
            }
        }
    }
}

fn idle_session() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    mtime_ago(&transcript, 9_000);
    (tmp, transcript)
}

fn params(rate: u32) -> Parameters {
    Parameters {
        frame_rate: rate,
        theme: Theme::default(),
        config_warnings: Vec::new(),
        initial_view: monitor::tui::layout::View::default(),
    }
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

/// Runs the loop with the script; returns the output and the final screen.
fn run_loop(
    transcript: &Path,
    script: Vec<(u64, Step)>,
    rate: u32,
    known_cpu: bool,
) -> (io::Result<Outcome>, String) {
    let (mut poller, mut observer) =
        Observer::start(transcript, POLL, STALENESS_INTERVAL, DEFAULT_LOG_CAP).expect("observer");
    let mut terminal = Terminal::new(TestBackend::new(140, 30)).expect("test terminal");
    let mut environment = Virtual::new(transcript, script);
    let reader = move || known_cpu.then_some(Duration::ZERO);
    let mut meter = Meter::new(reader, Duration::from_secs(1));
    let output = run(
        &mut terminal,
        &mut environment,
        &mut poller,
        &mut observer,
        &mut meter,
        &params(rate),
    );
    (output, buffer_text(&terminal))
}

fn key(c: char) -> Step {
    Step::Touch(Touch::character(c))
}

// ---------------------------------------------------------------- 13.2

#[test]
fn quitting_via_q_esc_and_ctrl_c_exits_with_code_zero() {
    for step in [
        key('q'),
        Step::Touch(Touch::esc()),
        Step::Touch(Touch::ctrl('c')),
    ] {
        let (_tmp, transcript) = idle_session();
        let (output, _) = run_loop(&transcript, vec![(500, step)], 4, false);
        let output = output.expect("loop without error");
        assert_eq!(output.code, 0);
        assert!(output.draws >= 1);
    }
}

#[test]
fn forty_runs_quitting_at_varied_instants_without_panic_or_error() {
    let (_tmp, transcript) = idle_session();
    let (mut panics, mut errors) = (0, 0);
    for k in 0..40u64 {
        let instant = k * 37 + (k % 7) * 13;
        let result = std::panic::catch_unwind(|| {
            run_loop(&transcript, vec![(instant, key('q'))], 4, true).0
        });
        match result {
            Err(_) => panics += 1,
            Ok(Err(_)) => errors += 1,
            Ok(Ok(output)) => assert_eq!(output.code, 0, "run {k}"),
        }
    }
    println!("13.2: 40 runs, {panics} panics, {errors} errors");
    assert_eq!((panics, errors), (0, 0));
}

#[test]
fn idle_session_without_events_does_not_redraw() {
    let (_tmp, transcript) = idle_session();
    // Meter without a read: the indicator stays "unknown" and does not change.
    let (output, screen) = run_loop(&transcript, vec![(5_000, key('q'))], 4, false);
    let output = output.expect("loop");
    // The scenario has no work at all: the session is idle and the only agent in the
    // `session_basic` fixture is completed (`"finished": true`). With a running
    // agent there would be an animation tick and the test would assert the opposite of the
    // behavior (see `idle_session_with_a_live_agent_animates`).
    assert!(screen.contains("active 0"), "no agent running:\n{screen}");
    assert!(screen.contains("○ idle"), "the session is idle:\n{screen}");
    println!("idle for 5 s: {} draws", output.draws);
    assert_eq!(output.draws, 1, "only the opening frame");
}

/// Idle session **with a running agent**: there is work on the screen, so the
/// animation tick exists and the panel draws at the rate pace. The animation
/// regime is "there is work", not "busy session".
#[test]
fn idle_session_with_a_live_agent_animates() {
    const AG: &str = "a1b2c3d4e5f607182";
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    rewrite_meta(&transcript, AG, |m| {
        m.as_object_mut().expect("object").remove("finished");
    });
    cool_agent(&transcript, AG);
    mtime_ago(&agent_transcript(&transcript, AG), 2);
    mtime_ago(&transcript, 9_000);
    let (output, screen) = run_loop(&transcript, vec![(5_000, key('q'))], 4, false);
    let output = output.expect("loop");
    println!(
        "idle with a live agent for 5 s at 4 frames/s: {} draws",
        output.draws
    );
    assert!(
        screen.contains("active 1"),
        "the agent is running:\n{screen}"
    );
    assert!(
        output.draws >= 15,
        "animation at 4 frames/s for 5 s: {} draws",
        output.draws
    );
}

fn unrecognized(screen: &str) -> u64 {
    let (_, rest) = screen
        .split_once("unrecognized lines ")
        .expect("the footer states the unrecognized lines");
    rest.split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|n| n.parse().ok())
        .expect("number")
}

const UNKNOWN_LINE: &str = "{\"type\":\"type-that-does-not-exist\"}\n";

#[test]
fn new_data_draws_on_the_poll_without_waiting_for_the_tick() {
    let (_tmp, transcript) = idle_session();
    let (base, base_screen) = run_loop(&transcript, vec![(450, key('q'))], 1, false);
    assert_eq!(base.expect("loop").draws, 1);
    // Appends at 250 ms; the 400 ms poll sees it. Ends at 450 ms, well before
    // any 1 s tick: even so the screen already shows the data.
    let (output, screen) = run_loop(
        &transcript,
        vec![
            (250, Step::Append(UNKNOWN_LINE.to_owned())),
            (450, key('q')),
        ],
        1,
        false,
    );
    assert_eq!(output.expect("loop").draws, 2);
    assert_eq!(unrecognized(&screen), unrecognized(&base_screen) + 1);
}

#[test]
fn frame_rate_limits_the_animation() {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    // A prompt opens a turn and the file is recent: busy session, there is a tick.
    append(&transcript, &format!("{}\n", prompt_line("opens-turn")));
    let draws = |rate| {
        let (output, _) = run_loop(&transcript, vec![(4_000, key('q'))], rate, false);
        output.expect("loop").draws
    };
    let (slow, default, fast) = (draws(1), draws(4), draws(8));
    println!("busy for 4 s: 1 fps={slow}, 4 fps={default}, 8 fps={fast} draws");
    assert!(slow < default && default < fast);
    assert!((14..=18).contains(&default), "4 fps in 4 s: {default}");
}

// ---------------------------------------------------------------- 13.1 in the loop

#[test]
fn typing_free_text_creates_no_input_field_and_does_not_redraw() {
    let (_tmp, transcript) = idle_session();
    let mut script: Vec<(u64, Step)> = "hello world, run this\n"
        .chars()
        .enumerate()
        .filter(|(_, c)| !matches!(c, 'q' | 'p' | 'b' | 'l' | 'a' | 's' | 'd' | '?' | '/'))
        .map(|(k, c)| (100 + k as u64, key(c)))
        .collect();
    script.push((
        150,
        Step::Touch(Touch::Key {
            key: Key::Other,
            ctrl: false,
        }),
    ));
    script.sort_by_key(|(ms, _)| *ms);
    script.push((900, key('q')));
    let (without_keys, screen_without) = run_loop(&transcript, vec![(900, key('q'))], 4, false);
    let (with_keys, screen_with) = run_loop(&transcript, script, 4, false);
    assert_eq!(
        with_keys.expect("loop").draws,
        without_keys.expect("loop").draws
    );
    assert_eq!(
        screen_with, screen_without,
        "typed text does not appear anywhere"
    );
    assert!(!screen_with.contains("hello world"));
}

fn screen_log(screen: &str) -> Vec<&str> {
    let lines: Vec<&str> = screen.lines().collect();
    // Without the title and legend (top) nor the footer: only what the log shows, and
    // without the border nor the scrollbar column, which moves with the window
    // (it has its own test, in 18.5).
    lines[lines.len() - 14..lines.len() - 2]
        .iter()
        .map(|l| l.trim_end_matches(['│', '▓', '░', ' ']))
        .collect()
}

#[test]
fn p_pauses_and_resumes_scrolling_in_the_frame_and_question_mark_shows_the_help() {
    let (_tmp, transcript) = idle_session();
    let line = format!(
        "{}\n",
        prompt_line("arrived-during-the-pause")
            .replace("2026-11-20T18:44:32", "2026-11-21T00:00:00")
    );
    let (_, base) = run_loop(&transcript, vec![(700, key('q'))], 4, false);
    // Pause at 100 ms; the data arrives at 250 ms and stays outside the window.
    let (_, paused) = run_loop(
        &transcript,
        vec![
            (100, key('p')),
            (250, Step::Append(line.clone())),
            (700, key('q')),
        ],
        4,
        false,
    );
    assert!(paused.contains("scroll paused (+1 new)"), "{paused}");
    assert_eq!(screen_log(&paused), screen_log(&base));
    let (_, resumed) = run_loop(
        &transcript,
        vec![
            (100, key('p')),
            (250, Step::Append(line)),
            (500, key('p')),
            (700, key('q')),
        ],
        4,
        false,
    );
    assert!(!resumed.contains("scroll paused"), "{resumed}");
    assert_ne!(
        screen_log(&resumed),
        screen_log(&base),
        "log did not follow"
    );

    let (_, help) = run_loop(
        &transcript,
        vec![(100, key('?')), (300, key('q'))],
        4,
        false,
    );
    for expected in ["shortcuts (read-only)", "Ctrl+C", "quit", "scrolling"] {
        assert!(help.contains(expected), "missing {expected:?}\n{help}");
    }
    let (_, closed) = run_loop(
        &transcript,
        vec![(100, key('?')), (200, key('?')), (300, key('q'))],
        4,
        false,
    );
    assert!(!closed.contains("shortcuts (read-only)"));
}

// ---------------------------------------------------------------- latency

/// Smallest delay between appending a line to the transcript and seeing it in the
/// drawn buffer, measured on the loop's virtual clock (deterministic): appends at
/// 1,001 ms (right after a poll, the worst case) and ends `delay` ms later; sweeps the delay in 10 ms steps.
fn latency_until_visible(rate: u32, busy: bool) -> u64 {
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_basic");
    if busy {
        append(&transcript, &format!("{}\n", prompt_line("opens-turn")));
    } else {
        mtime_ago(&transcript, 9_000);
    }
    let line = format!(
        "{}\n",
        prompt_line("arrived-now").replace("2026-11-20T18:44:32", "2026-11-21T00:00:00")
    );
    for delay in (0..=1_000u64).step_by(5) {
        let (output, screen) = run_loop(
            &transcript_copy(&transcript, &tmp, delay),
            vec![
                (1_001, Step::Append(line.clone())),
                (1_001 + delay, key('q')),
            ],
            rate,
            false,
        );
        output.expect("loop");
        if screen.contains("arrived-now") {
            return delay;
        }
    }
    u64::MAX
}

/// Each measurement starts from a clean copy of the transcript (the previous one already received
/// the appended line).
fn transcript_copy(original: &Path, tmp: &TempDir, n: u64) -> std::path::PathBuf {
    let destination = tmp.path().join(format!("copy-{n}.jsonl"));
    let mut base = std::fs::read_to_string(original).expect("read");
    // The original accumulates appends from earlier measurements: cut at the marker.
    if let Some(p) = base.find("arrived-now") {
        base.truncate(base[..p].rfind('\n').map_or(0, |k| k + 1));
    }
    std::fs::write(&destination, base).expect("copy");
    destination
}

#[test]
fn new_line_reaches_the_buffer_within_one_poll_idle_or_busy() {
    for (rate, busy) in [(4, false), (4, true), (1, true)] {
        let delay = latency_until_visible(rate, busy);
        println!("latency (virtual): rate {rate}, busy {busy}: {delay} ms");
        // The poll is 200 ms; the spec limit is 1 s.
        assert!(delay <= 250, "rate {rate}, busy {busy}: {delay} ms");
    }
}

// ---------------------------------------------------------------- 15.1

#[test]
fn statistics_busy_plus_idle_closes_with_the_window_until_exit() {
    // The last draw occurs before 730 ms; the interval until exit is also
    // debited, so that the sum of the regimes is the whole window.
    let window_ms = 730;
    for script in [
        vec![(window_ms, key('q'))],
        vec![(window_ms, Step::Touch(Touch::ctrl('c')))],
    ] {
        let (_tmp, transcript) = idle_session();
        let (output, _) = run_loop(&transcript, script, 4, false);
        let output = output.expect("loop without error");
        assert_eq!(
            output.busy.time + output.idle.time,
            Duration::from_millis(window_ms),
            "busy {:?} + idle {:?}",
            output.busy.time,
            output.idle.time
        );
    }
}

// ---------------------------------------------------------------- the console (`/`)

/// With the console open there is no shortcut: `q` types a q instead of quitting,
/// and Ctrl+C still quits (the user is never trapped inside the console).
#[test]
fn with_the_console_open_q_does_not_quit_and_ctrl_c_does() {
    let (_tmp, transcript) = idle_session();
    let script = vec![
        (100, key('/')),
        (200, key('q')),
        (300, Step::Touch(Touch::ctrl('c'))),
    ];
    let (output, screen) = run_loop(&transcript, script, 4, false);
    let output = output.expect("loop without error");
    assert_eq!(output.code, 0, "Ctrl+C quits from inside the console");
    assert!(
        screen.contains("/q▌"),
        "`q` became text on the console's line:\n{screen}"
    );
    assert!(
        !screen.contains("tokens "),
        "the console took the status bar's line:\n{screen}"
    );
}

/// End to end: the command reaches the panel's color and the bar says so in text.
/// The transcript's `/color` is the default; the console overrides it, and
/// `color auto` gives it back.
#[test]
fn the_console_overrides_the_color_of_the_transcript_and_auto_gives_it_back() {
    let cases: [(&str, &[&str], &str); 3] = [
        ("transcript only", &[], "color green"),
        ("console overrides", &["color pink"], "color pink"),
        (
            "auto goes back to the transcript",
            &["color pink", "color auto"],
            "color green",
        ),
    ];
    for (name, commands, expected) in cases {
        let (_tmp, transcript) = idle_session();
        append(
            &transcript,
            &format!(
                "{{\"type\":\"agent-color\",\"agentColor\":\"green\",\"sessionId\":\"{SESSION}\"}}\n"
            ),
        );
        // One key per virtual millisecond: `/`, the command and Enter.
        let mut script = Vec::new();
        let mut instant = 300;
        for line in commands {
            script.push((instant, key('/')));
            for c in line.chars() {
                instant += 1;
                script.push((instant, key(c)));
            }
            instant += 1;
            script.push((
                instant,
                Step::Touch(Touch::Key {
                    key: Key::Enter,
                    ctrl: false,
                }),
            ));
            instant += 100;
        }
        script.push((instant + 100, Step::Touch(Touch::esc())));
        let (output, screen) = run_loop(&transcript, script, 4, false);
        assert_eq!(output.expect("loop without error").code, 0, "{name}");
        assert!(
            screen.contains(expected),
            "{name}: the bar states `{expected}`:\n{screen}"
        );
    }
}
