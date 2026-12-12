use app::auto_discovery;
use app::cli::{self, Command, PanelOptions, Target};
use app::cpu::process_cpu_time;
use app::discovery::{
    ChosenSession, WaitFilter, resolve_all, resolve_with_root, try_resolve_waiting_all,
    try_resolve_waiting_with_root,
};
use app::headless;
use app::launch;
use app::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use app::opencode::default_opencode_root;
use app::polling::POLL_INTERVAL;
use app::tui::config::config_from_environment;
use app::tui::cpu_meter::Meter;
use app::tui::event_loop::{self, Parameters};
use app::tui::frame::{reset_slow_path_counter, strings_on_slow_path};
use app::tui::term_gfx::GfxSession;
use app::tui::terminal::{Guard, RealEnvironment, install_panic_hook, install_signal_handlers};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::collections::HashSet;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

/// What the panel measured about itself (`--stats`).
struct Measure {
    /// Wall time of the loop, without the initial load.
    window: Duration,
    /// Strings that entered the expensive width path (D5) inside the loop.
    expensive_measures: u64,
    /// CPU consumed until the loop started (history load and opening).
    load: Option<Duration>,
    /// CPU consumed inside the loop; `None` if the system did not report it.
    steady_state: Option<Duration>,
}

fn rate(draws_per_second: Option<f64>) -> String {
    draws_per_second.map_or_else(|| "n/a".to_owned(), |t| format!("{t:.2}/s"))
}

/// A single line, on `stderr`: the loop's average CPU (percentage of one core,
/// the same method as the title bar indicator), window, initial load
/// separately and draws per regime.
fn statistics_line(m: &Measure, s: &event_loop::Outcome) -> String {
    let cpu = m.steady_state.filter(|_| !m.window.is_zero()).map_or_else(
        || "unknown".to_owned(),
        |c| format!("{:.2}%", c.as_secs_f64() / m.window.as_secs_f64() * 100.0),
    );
    let load = m.load.map_or_else(
        || "unknown".to_owned(),
        |c| format!("{:.3} s", c.as_secs_f64()),
    );
    format!(
        "statistics: cpu {cpu} of one core | window {:.1} s | initial load {load} of CPU (outside the window) | strings in the expensive width path {} ({:.0}/s) | draws {} (busy {} in {:.1} s = {}; idle {} in {:.1} s = {})",
        m.window.as_secs_f64(),
        m.expensive_measures,
        m.expensive_measures as f64 / m.window.as_secs_f64().max(f64::EPSILON),
        s.draws,
        s.busy.draws,
        s.busy.time.as_secs_f64(),
        rate(s.busy.draws_per_second()),
        s.idle.draws,
        s.idle.time.as_secs_f64(),
        rate(s.idle.draws_per_second()),
    )
}

/// Usage error (invalid argument): code 2. The other errors: code 1.
enum Failure {
    Usage(String),
    Execution(String),
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(Failure::Usage(message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(2)
        }
        Err(Failure::Execution(message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<u8, Failure> {
    let current = std::env::current_dir().map_err(|e| Failure::Execution(e.to_string()))?;
    let command = cli::parse(std::env::args().skip(1), current).map_err(Failure::Usage)?;
    match command {
        Command::Help => {
            print!("{}", cli::help_text());
            Ok(0)
        }
        Command::LaunchHelp => {
            print!("{}", cli::launch_help_text());
            Ok(0)
        }
        Command::Version => {
            println!("{}", cli::version_text());
            Ok(0)
        }
        Command::Launch(opts) => launch::run(&opts).map_err(Failure::Execution),
        Command::Headless(target, config) => {
            let chosen = choose(&target)?;
            let out = &mut io::stdout().lock();
            headless::run_session(&chosen, &config, out)
                .map_err(|e| Failure::Execution(read_error(&chosen, &e)))?;
            Ok(0)
        }
        Command::Panel(target, opts) => panel(&target, &opts),
    }
}

fn choose(target: &Target) -> Result<ChosenSession, Failure> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    if target.auto {
        let target_dir = target
            .request
            .project
            .as_deref()
            .unwrap_or(&target.request.current_dir);
        let staleness = STALENESS_INTERVAL
            .to_std()
            .unwrap_or(Duration::from_secs(300));
        let detection = if let Some(root) = &target.root {
            auto_discovery::detect_with_root(
                root,
                target.source,
                target_dir,
                home.as_deref(),
                SystemTime::now(),
                staleness,
            )
        } else {
            let home =
                home.ok_or_else(|| Failure::Execution("HOME not set; use --root".to_owned()))?;
            let claude_root = home.join(".claude");
            let agy_root = home.join(".gemini").join("antigravity-cli");
            let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home));
            auto_discovery::detect_all(
                Some(&claude_root),
                Some(&agy_root),
                opencode_root.as_deref(),
                target.source,
                target_dir,
                Some(&home),
                SystemTime::now(),
                staleness,
            )
        }
        .map_err(|e| Failure::Execution(e.to_string()))?;
        return Ok(detection.chosen);
    }
    if let Some(root) = &target.root {
        return resolve_with_root(root, target.source, &target.request)
            .map_err(|e| Failure::Execution(e.to_string()));
    }
    if target.request.file.is_some() {
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
        return resolve_all(
            None,
            agy_root.as_deref(),
            opencode_root.as_deref(),
            target.source,
            &target.request,
        )
        .map_err(|e| Failure::Execution(e.to_string()));
    }
    let home = home.ok_or_else(|| Failure::Execution("HOME not set; use --root".to_owned()))?;
    let claude_root = home.join(".claude");
    let agy_root = home.join(".gemini").join("antigravity-cli");
    let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home));
    resolve_all(
        Some(&claude_root),
        Some(&agy_root),
        opencode_root.as_deref(),
        target.source,
        &target.request,
    )
    .map_err(|e| Failure::Execution(e.to_string()))
}

fn build_wait_filter(opts: &PanelOptions) -> WaitFilter {
    WaitFilter {
        wait_new: opts.wait_new,
        after_ms: opts.after_ms,
        exclude_sessions: opts
            .exclude_sessions
            .iter()
            .cloned()
            .collect::<HashSet<_>>(),
    }
}

/// Non-failing session poll used when `--wait` or `--wait-new` is active.
/// Ready to be passed directly into `tui::event_loop::run_waiting` after merge.
fn try_choose_waiting(
    target: &Target,
    filter: &WaitFilter,
) -> Result<Option<ChosenSession>, Failure> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
    if let Some(root) = &target.root {
        return try_resolve_waiting_with_root(root, target.source, &target.request, filter)
            .map_err(|e| Failure::Execution(e.to_string()));
    }
    if target.request.file.is_some() {
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
        return try_resolve_waiting_all(
            None,
            agy_root.as_deref(),
            opencode_root.as_deref(),
            target.source,
            &target.request,
            filter,
        )
        .map_err(|e| Failure::Execution(e.to_string()));
    }
    let home = home.ok_or_else(|| Failure::Execution("HOME not set; use --root".to_owned()))?;
    let claude_root = home.join(".claude");
    let agy_root = home.join(".gemini").join("antigravity-cli");
    let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home));
    try_resolve_waiting_all(
        Some(&claude_root),
        Some(&agy_root),
        opencode_root.as_deref(),
        target.source,
        &target.request,
        filter,
    )
    .map_err(|e| Failure::Execution(e.to_string()))
}

fn read_error(chosen: &ChosenSession, e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            format!("no read permission on {}", chosen.path.display())
        }
        _ => format!("error reading {}: {e}", chosen.path.display()),
    }
}

fn panel(target: &Target, opts: &PanelOptions) -> Result<u8, Failure> {
    let waiting_mode = opts.wait || opts.wait_new;
    let initial_chosen = if waiting_mode {
        let filter = build_wait_filter(opts);
        try_choose_waiting(target, &filter)?
    } else {
        Some(choose(target)?)
    };
    // Without an interactive terminal, the escape sequences would end up in a file
    // or pipe: refuses with a readable line.
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err(Failure::Execution(
            "the panel needs an interactive terminal (input and output); use --headless for text output"
                .to_owned(),
        ));
    }
    let Some(chosen) = initial_chosen else {
        // wired after tui-author merge: invoke `event_loop::run_waiting` polling `try_choose_waiting`
        // until the session transcript appears instead of returning early here.
        return Err(Failure::Execution(
            "no matching session yet (waiting TUI attaches once tui-author's run_waiting is merged)"
                .to_owned(),
        ));
    };
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let configuracao = config_from_environment(xdg.as_deref(), home.as_deref());

    // The history load comes before taking over the terminal: an error here
    // comes out on the normal screen, readable.
    let (mut poller, mut observer) =
        Observer::start_for_session(&chosen, POLL_INTERVAL, STALENESS_INTERVAL, DEFAULT_LOG_CAP)
            .map_err(|e| Failure::Execution(read_error(&chosen, &e)))?;

    let mut parameters = Parameters::from_config(configuracao);
    if opts.logs {
        parameters.initial_view.boxes_only = false;
    }
    // wired after tui-author merge: construct `event_loop::RuntimeOptions` from
    // `opts.{tmux_auto_resize, tmux_pane, log_lines, watch_pid}` and call
    // `event_loop::run_with_options` (or `event_loop::run_waiting` with `WaitingInfo`
    // + `try_choose_waiting` when `waiting_mode && initial_chosen.is_none()`).
    let terminal_failure = |e: io::Error| Failure::Execution(format!("terminal error: {e}"));

    install_panic_hook();
    install_signal_handlers();
    let output = {
        let mut terminal =
            Terminal::new(CrosstermBackend::new(io::stdout())).map_err(terminal_failure)?;
        let _guarda = Guard::enter().map_err(terminal_failure)?;
        let mut environment = RealEnvironment::new();
        let mut meter = Meter::of_process();
        let mut gfx = GfxSession::detect(io::stdout());
        // The statistics window starts here: the history load and the opening
        // of the terminal have already passed and do not enter the steady state.
        reset_slow_path_counter();
        let cpu_start = process_cpu_time();
        let start = Instant::now();
        let loop_result = event_loop::run_with_gfx(
            &mut terminal,
            &mut environment,
            &mut poller,
            &mut observer,
            &mut meter,
            &parameters,
            Some(&mut gfx),
        );
        // `Guard` restores the cursor and screen; if `stdout` is already closed
        // (e.g., terminal hangup), `ratatui::Terminal::drop` would `eprintln!` and
        // panic when `show_cursor()` fails on a dead PTY.
        if terminal.show_cursor().is_err() {
            std::mem::forget(terminal);
        }
        let loop_output = loop_result.map_err(terminal_failure)?;
        let window = start.elapsed();
        let expensive_measures = strings_on_slow_path();
        let cpu_end = process_cpu_time();
        // `terminal` and the guard go out of scope here: the terminal is restored before any printing.
        (
            loop_output,
            Measure {
                window,
                expensive_measures,
                load: cpu_start,
                steady_state: cpu_start.zip(cpu_end).map(|(a, b)| b.saturating_sub(a)),
            },
        )
    };
    let (output, measure) = output;
    if opts.stats {
        let _ = writeln!(io::stderr(), "{}", statistics_line(&measure, &output));
    }
    Ok(u8::try_from(output.code).unwrap_or(1))
}
