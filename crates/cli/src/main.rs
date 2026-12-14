use agent_manager::cli::{self, Command, PanelOptions, Target};
use agent_manager::launch;
use agent_manager::memory_cli;
use agent_manager::tmux_status;
use monitor::auto_discovery;
use monitor::cpu::process_cpu_time;
use monitor::discovery::{
    ChosenSession, FollowTracker, SourceChoice, WaitFilter, resolve_all_sources, resolve_with_root,
    try_resolve_waiting_sources, try_resolve_waiting_with_root,
};
use monitor::headless;
use monitor::nodes_codex::default_codex_root;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::opencode::default_opencode_root;
use monitor::polling::{POLL_INTERVAL, Poller};
use monitor::tui::config::config_from_environment;
use monitor::tui::cpu_meter::Meter;
use monitor::tui::event_loop::{self, Parameters, RuntimeOptions, WaitingInfo};
use monitor::tui::frame::{reset_slow_path_counter, strings_on_slow_path};
use monitor::tui::layout::DEFAULT_TARGET_LOG_LINES;
use monitor::tui::term_gfx::GfxSession;
use monitor::tui::terminal::{Guard, RealEnvironment, install_panic_hook, install_signal_handlers};
use monitor_domain::SessionPlatform;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        Command::InstallHelp => {
            print!("{}", cli::install_help_text());
            Ok(0)
        }
        Command::UninstallHelp => {
            print!("{}", cli::uninstall_help_text());
            Ok(0)
        }
        Command::LaunchHelp => {
            print!("{}", cli::launch_help_text());
            Ok(0)
        }
        Command::McpHelp => {
            print!("{}", cli::mcp_help_text());
            Ok(0)
        }
        Command::MemoryHelp => {
            print!("{}", cli::memory_help_text());
            Ok(0)
        }
        Command::TmuxPopupHelp => {
            print!("{}", cli::tmux_popup_help_text());
            Ok(0)
        }
        Command::TmuxStatusHelp => {
            print!("{}", cli::tmux_status_help_text());
            Ok(0)
        }
        Command::Version => {
            println!("{}", cli::version_text());
            Ok(0)
        }
        Command::InstallMemory(opts) => {
            memory_cli::run_install_memory(&opts).map_err(Failure::Execution)
        }
        Command::UninstallMemory(opts) => {
            memory_cli::run_uninstall_memory(&opts).map_err(Failure::Execution)
        }
        Command::Launch(opts) => launch::run(&opts).map_err(Failure::Execution),
        Command::Mcp(opts) => memory_cli::run_mcp(&opts).map_err(Failure::Execution),
        Command::Memory(cmd) => memory_cli::run_memory(&cmd).map_err(Failure::Execution),
        Command::TmuxToggle(pane_id) => {
            launch::run_tmux_toggle(pane_id.as_deref()).map_err(Failure::Execution)
        }
        Command::TmuxPopup(opts) => launch::run_tmux_popup(&opts).map_err(Failure::Execution),
        Command::TmuxStatus(opts) => {
            let out = &mut io::stdout().lock();
            tmux_status::run(&opts, out).map_err(|e| Failure::Execution(e.to_string()))
        }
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
            let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
            let claude_root = home.join(".claude");
            let agy_root = home.join(".gemini").join("antigravity-cli");
            let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home));
            let codex_root = default_codex_root(Some(&home), codex_home.as_deref());
            auto_discovery::detect_all_sources(
                Some(&claude_root),
                Some(&agy_root),
                opencode_root.as_deref(),
                codex_root.as_deref(),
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
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    if target.request.file.is_some() {
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
        let codex_root = default_codex_root(home.as_deref(), codex_home.as_deref());
        return resolve_all_sources(
            None,
            agy_root.as_deref(),
            opencode_root.as_deref(),
            codex_root.as_deref(),
            target.source,
            &target.request,
        )
        .map_err(|e| Failure::Execution(e.to_string()));
    }
    let home = home.ok_or_else(|| Failure::Execution("HOME not set; use --root".to_owned()))?;
    let claude_root = home.join(".claude");
    let agy_root = home.join(".gemini").join("antigravity-cli");
    let opencode_root = default_opencode_root(xdg_data_home.as_deref(), Some(&home));
    let codex_root = default_codex_root(Some(&home), codex_home.as_deref());
    resolve_all_sources(
        Some(&claude_root),
        Some(&agy_root),
        opencode_root.as_deref(),
        codex_root.as_deref(),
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
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    if let Some(root) = &target.root {
        return try_resolve_waiting_with_root(root, target.source, &target.request, filter)
            .map_err(|e| Failure::Execution(e.to_string()));
    }
    if target.request.file.is_some() {
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
        let codex_root = default_codex_root(home.as_deref(), codex_home.as_deref());
        return try_resolve_waiting_sources(
            None,
            agy_root.as_deref(),
            opencode_root.as_deref(),
            codex_root.as_deref(),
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
    let codex_root = default_codex_root(Some(&home), codex_home.as_deref());
    try_resolve_waiting_sources(
        Some(&claude_root),
        Some(&agy_root),
        opencode_root.as_deref(),
        codex_root.as_deref(),
        target.source,
        &target.request,
        filter,
    )
    .map_err(|e| Failure::Execution(e.to_string()))
}

fn build_waiting_info(target: &Target, opts: &PanelOptions) -> WaitingInfo {
    let (platform, source_name) = match target.source {
        SourceChoice::Claude => (Some(SessionPlatform::ClaudeCode), Some("claude")),
        SourceChoice::Antigravity => (Some(SessionPlatform::Antigravity), Some("antigravity")),
        SourceChoice::OpenCode => (Some(SessionPlatform::OpenCode), Some("opencode")),
        SourceChoice::Codex => (Some(SessionPlatform::Codex), Some("codex")),
        SourceChoice::Auto => (None, None),
    };
    let project_name = target
        .request
        .project
        .as_deref()
        .unwrap_or(&target.request.current_dir)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    let label = match (source_name, project_name) {
        (Some(src), _) => src.to_owned(),
        (None, _) if target.request.session.is_some() => target
            .request
            .session
            .clone()
            .unwrap_or_else(|| "session".to_owned()),
        (None, Some(proj)) => proj.to_owned(),
        (None, None) => "session".to_owned(),
    };
    let message = match (source_name, opts.wait_new) {
        (Some(src), true) => format!("waiting for new {src} session..."),
        (Some(src), false) => format!("waiting for {src} session..."),
        (None, true) => "waiting for new session...".to_owned(),
        (None, false) => "waiting for session...".to_owned(),
    };
    WaitingInfo::new(label, platform, message)
}

fn read_error(chosen: &ChosenSession, e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            format!("no read permission on {}", chosen.path.display())
        }
        _ => format!("error reading {}: {e}", chosen.path.display()),
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Builds a read-only [`FollowTracker`] scoped to `target`'s project directory
/// and concrete source (narrowing `SourceChoice::Auto` from `initial_chosen` when
/// already attached so following one platform never jumps to another).
fn build_follow_tracker(
    target: &Target,
    opts: &PanelOptions,
    initial_chosen: Option<&ChosenSession>,
) -> Option<FollowTracker> {
    let source = match (target.source, initial_chosen) {
        (SourceChoice::Auto, Some(chosen)) => SourceChoice::from_source_kind(chosen.source),
        (other, _) => other,
    };
    let (claude_root, antigravity_root, opencode_root, codex_root) =
        if let Some(root) = &target.root {
            match source {
                SourceChoice::Claude => (Some(root.clone()), None, None, None),
                SourceChoice::Antigravity => (None, Some(root.clone()), None, None),
                SourceChoice::OpenCode => (None, None, Some(root.clone()), None),
                SourceChoice::Codex => (None, None, None, Some(root.clone())),
                SourceChoice::Auto => (
                    Some(root.clone()),
                    Some(root.clone()),
                    Some(root.clone()),
                    Some(root.clone()),
                ),
            }
        } else {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
            let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
            let claude = home.as_ref().map(|h| h.join(".claude"));
            let agy = home
                .as_ref()
                .map(|h| h.join(".gemini").join("antigravity-cli"));
            let opencode = default_opencode_root(xdg_data_home.as_deref(), home.as_deref());
            let codex = default_codex_root(home.as_deref(), codex_home.as_deref());
            if claude.is_none() && agy.is_none() && opencode.is_none() && codex.is_none() {
                return None;
            }
            (claude, agy, opencode, codex)
        };
    let project_dir = target
        .request
        .project
        .clone()
        .or_else(|| {
            initial_chosen
                .and_then(|c| c.directory.as_deref())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| target.request.current_dir.clone());
    let initial_session_id = initial_chosen
        .map(|c| c.session.as_str())
        .or(target.request.session.as_deref());

    Some(FollowTracker::new_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        codex_root,
        source,
        project_dir,
        &opts.exclude_sessions,
        initial_session_id,
        now_epoch_ms(),
    ))
}

/// Builds the live `--follow` probe closure for `event_loop::run_with_options_and_follow`
/// and `event_loop::run_waiting_with_follow`.
///
/// Defers switching whenever `current_is_idle` is `false` so a sibling terminal
/// starting a new session in the same directory never hijacks an actively working session.
/// When a candidate new session appears while idle, checks sibling tmux pane claims:
/// - If already claimed by another live pane, permanently ignores it.
/// - If another live pane in the same workspace is still waiting (`--wait-new`) for its
///   brand-new session, yields (`unsee`) so the newly launched pane claims it first.
fn make_follow_probe_with_claims<F, G>(
    tracker: Option<Rc<RefCell<FollowTracker>>>,
    mut check_claims: F,
    mut on_attached: G,
) -> impl FnMut(bool) -> io::Result<Option<(Poller, Observer)>>
where
    F: FnMut() -> launch::SiblingPaneClaims,
    G: FnMut(&str),
{
    move |current_is_idle: bool| {
        if !current_is_idle {
            return Ok(None);
        }
        let Some(tracker) = tracker.as_ref() else {
            return Ok(None);
        };
        let chosen = {
            let mut guard = tracker.borrow_mut();
            match guard.poll_next() {
                Ok(Some(chosen)) => chosen,
                Ok(None) => return Ok(None),
                Err(msg) => return Err(io::Error::other(msg)),
            }
        };
        let claims = check_claims();
        if claims.claimed_sessions.contains(chosen.session.as_str()) {
            // Claimed by a sibling pane: keep it in `seen_sessions` so it is ignored forever.
            return Ok(None);
        }
        if claims.has_waiting_sibling_in_project {
            // Another pane in this directory is waiting for a brand-new session: yield
            // so the waiting sibling claims it before we consider following it.
            tracker.borrow_mut().unsee(chosen.session.as_str());
            return Ok(None);
        }
        match Observer::start_for_session(
            &chosen,
            POLL_INTERVAL,
            STALENESS_INTERVAL,
            DEFAULT_LOG_CAP,
        ) {
            Ok(pair) => {
                on_attached(chosen.session.as_str());
                Ok(Some(pair))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tracker.borrow_mut().unsee(chosen.session.as_str());
                Ok(None)
            }
            Err(e) => {
                tracker.borrow_mut().unsee(chosen.session.as_str());
                Err(io::Error::new(e.kind(), read_error(&chosen, &e)))
            }
        }
    }
}

fn make_follow_probe(
    tracker: Option<Rc<RefCell<FollowTracker>>>,
    agent_pane: Option<String>,
    project_dir: PathBuf,
) -> impl FnMut(bool) -> io::Result<Option<(Poller, Observer)>> {
    let claim_pane = agent_pane.clone();
    let pin_pane = agent_pane;
    make_follow_probe_with_claims(
        tracker,
        move || launch::query_sibling_pane_claims(claim_pane.as_deref(), &project_dir),
        move |session_id| {
            if let Some(pane) = pin_pane.as_deref() {
                launch::pin_pane_session_id(pane, session_id);
            }
        },
    )
}

enum InitialPanelSession {
    Attached(Box<(Poller, Observer)>),
    Waiting(WaitFilter),
}

struct PreparedPanel {
    project_dir: PathBuf,
    follow_tracker: Option<Rc<RefCell<FollowTracker>>>,
    session: InitialPanelSession,
    parameters: Parameters,
    runtime_options: RuntimeOptions,
}

fn resolve_initial_choice(
    target: &Target,
    opts: &PanelOptions,
    project_dir: &Path,
) -> Result<(Option<ChosenSession>, Option<WaitFilter>), Failure> {
    let waiting_mode = opts.wait || opts.wait_new;
    let mut wait_filter = waiting_mode.then(|| build_wait_filter(opts));
    if let Some(filter) = wait_filter.as_mut().filter(|f| f.wait_new) {
        let claims =
            launch::query_sibling_pane_claims(opts.tmux_agent_pane.as_deref(), project_dir);
        filter.exclude_sessions.extend(claims.claimed_sessions);
    }
    let initial_chosen = if let Some(filter) = wait_filter.as_ref() {
        try_choose_waiting(target, filter)?
    } else {
        Some(choose(target)?)
    };
    if let (Some(chosen), Some(pane)) = (initial_chosen.as_ref(), opts.tmux_agent_pane.as_deref()) {
        launch::pin_pane_session_id(pane, chosen.session.as_str());
    }
    Ok((initial_chosen, wait_filter))
}

fn prepare_panel(target: &Target, opts: &PanelOptions) -> Result<PreparedPanel, Failure> {
    let project_dir = target
        .request
        .project
        .clone()
        .unwrap_or_else(|| target.request.current_dir.clone());
    let (initial_chosen, wait_filter) = resolve_initial_choice(target, opts, &project_dir)?;

    // Without an interactive terminal, the escape sequences would end up in a file
    // or pipe: refuses with a readable line.
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err(Failure::Execution(
            "the panel needs an interactive terminal (input and output); use --headless for text output"
                .to_owned(),
        ));
    }

    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let configuracao = config_from_environment(xdg.as_deref(), home.as_deref());

    // Snapshot pre-existing sessions for `--follow` (and live `/follow on`) before
    // entering the terminal loop so sibling sessions in the same project are never jumped to.
    let follow_tracker = build_follow_tracker(target, opts, initial_chosen.as_ref())
        .map(|t| Rc::new(RefCell::new(t)));

    // When a session already exists, load its history before taking over the terminal:
    // an error here comes out on the normal screen, readable.
    let session = match initial_chosen {
        Some(chosen) => {
            let pair = Observer::start_for_session(
                &chosen,
                POLL_INTERVAL,
                STALENESS_INTERVAL,
                DEFAULT_LOG_CAP,
            )
            .map_err(|e| Failure::Execution(read_error(&chosen, &e)))?;
            InitialPanelSession::Attached(Box::new(pair))
        }
        None => {
            InitialPanelSession::Waiting(wait_filter.unwrap_or_else(|| build_wait_filter(opts)))
        }
    };

    let mut parameters = Parameters::from_config(configuracao);
    if opts.logs {
        parameters.initial_view.boxes_only = false;
    } else if opts.boxes_only {
        parameters.initial_view.boxes_only = true;
    }
    let runtime_options = RuntimeOptions {
        tmux_auto_resize: opts.tmux_auto_resize,
        tmux_pane: opts.tmux_pane.clone(),
        tmux_agent_pane: opts.tmux_agent_pane.clone(),
        target_log_lines: opts.log_lines.unwrap_or(DEFAULT_TARGET_LOG_LINES),
        watch_pid: opts.watch_pid,
    };

    Ok(PreparedPanel {
        project_dir,
        follow_tracker,
        session,
        parameters,
        runtime_options,
    })
}

fn make_wait_probe<'a>(
    target: &'a Target,
    mut live_filter: WaitFilter,
    wait_tracker: Option<Rc<RefCell<FollowTracker>>>,
    wait_agent_pane: Option<String>,
    wait_project_dir: PathBuf,
) -> impl FnMut() -> io::Result<Option<(Poller, Observer)>> + 'a {
    move || {
        let chosen = match try_choose_waiting(target, &live_filter) {
            Ok(Some(chosen)) => chosen,
            Ok(None) => return Ok(None),
            Err(Failure::Execution(msg) | Failure::Usage(msg)) => {
                return Err(io::Error::other(msg));
            }
        };
        if live_filter.wait_new {
            let claims =
                launch::query_sibling_pane_claims(wait_agent_pane.as_deref(), &wait_project_dir);
            if claims.claimed_sessions.contains(chosen.session.as_str()) {
                live_filter
                    .exclude_sessions
                    .insert(chosen.session.as_str().to_owned());
                return Ok(None);
            }
        }
        match Observer::start_for_session(
            &chosen,
            POLL_INTERVAL,
            STALENESS_INTERVAL,
            DEFAULT_LOG_CAP,
        ) {
            Ok(pair) => {
                if let Some(pane) = wait_agent_pane.as_deref() {
                    launch::pin_pane_session_id(pane, chosen.session.as_str());
                }
                if let Some(tracker) = wait_tracker.as_ref() {
                    let mut guard = tracker.borrow_mut();
                    guard.pin_source_from_kind(chosen.source);
                    guard.record_attached(chosen.session.as_str(), now_epoch_ms());
                }
                Ok(Some(pair))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io::Error::new(e.kind(), read_error(&chosen, &e))),
        }
    }
}

fn run_panel_terminal(
    target: &Target,
    opts: &PanelOptions,
    prepared: PreparedPanel,
) -> Result<(event_loop::Outcome, Measure), Failure> {
    let terminal_failure = |e: io::Error| Failure::Execution(format!("terminal error: {e}"));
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
    let follow_probe = make_follow_probe(
        prepared.follow_tracker.clone(),
        opts.tmux_agent_pane.clone(),
        prepared.project_dir.clone(),
    );
    let loop_result = match prepared.session {
        InitialPanelSession::Attached(mut pair) => {
            let (poller, observer) = pair.as_mut();
            event_loop::run_with_options_and_follow(
                &mut terminal,
                &mut environment,
                poller,
                observer,
                &mut meter,
                &prepared.parameters,
                &prepared.runtime_options,
                Some(&mut gfx),
                opts.follow,
                follow_probe,
            )
        }
        InitialPanelSession::Waiting(live_filter) => {
            let waiting = build_waiting_info(target, opts);
            let probe = make_wait_probe(
                target,
                live_filter,
                prepared.follow_tracker,
                opts.tmux_agent_pane.clone(),
                prepared.project_dir,
            );
            event_loop::run_waiting_with_follow(
                &mut terminal,
                &mut environment,
                waiting,
                probe,
                &mut meter,
                &prepared.parameters,
                &prepared.runtime_options,
                Some(&mut gfx),
                opts.follow,
                follow_probe,
            )
        }
    };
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
    Ok((
        loop_output,
        Measure {
            window,
            expensive_measures,
            load: cpu_start,
            steady_state: cpu_start.zip(cpu_end).map(|(a, b)| b.saturating_sub(a)),
        },
    ))
}

fn panel(target: &Target, opts: &PanelOptions) -> Result<u8, Failure> {
    let prepared = prepare_panel(target, opts)?;
    install_panic_hook();
    install_signal_handlers();
    let (output, measure) = run_panel_terminal(target, opts, prepared)?;
    if opts.stats {
        let _ = writeln!(io::stderr(), "{}", statistics_line(&measure, &output));
    }
    Ok(u8::try_from(output.code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use monitor::discovery::{Precedence, Request};
    use monitor::translation::SourceKind;
    use monitor_domain::SessionId;

    #[test]
    fn build_follow_tracker_pins_auto_source_from_initial_session() {
        let target = Target {
            request: Request {
                project: Some(PathBuf::from("/does/not/exist/proj")),
                current_dir: PathBuf::from("/does/not/exist/proj"),
                ..Request::default()
            },
            root: Some(PathBuf::from("/does/not/exist/root")),
            source: SourceChoice::Auto,
            auto: false,
        };
        let opts = PanelOptions {
            follow: true,
            exclude_sessions: vec!["pre-existing".to_owned()],
            ..PanelOptions::default()
        };
        let chosen = ChosenSession {
            path: PathBuf::from("/does/not/exist/root/projects/p/sess-a.jsonl"),
            session: SessionId::new("sess-a"),
            precedence: Precedence::ProjectDirectory,
            source: SourceKind::Claude,
            directory: None,
        };
        let tracker = build_follow_tracker(&target, &opts, Some(&chosen)).expect("tracker");
        assert_eq!(tracker.source(), SourceChoice::Claude);
        assert!(tracker.seen_sessions().contains("sess-a"));
        assert!(tracker.seen_sessions().contains("pre-existing"));
    }

    #[test]
    fn make_follow_probe_defers_while_busy_and_handles_missing_tracker() {
        let mut probe_none = make_follow_probe(None, None, PathBuf::from("/does/not/exist/proj"));
        assert!(probe_none(false).unwrap().is_none());
        assert!(probe_none(true).unwrap().is_none());

        let tracker = FollowTracker::new(
            Some(PathBuf::from("/does/not/exist")),
            None,
            None,
            SourceChoice::Claude,
            PathBuf::from("/does/not/exist/proj"),
            &[],
            Some("sess-a"),
            now_epoch_ms(),
        );
        let mut probe = make_follow_probe(
            Some(Rc::new(RefCell::new(tracker))),
            None,
            PathBuf::from("/does/not/exist/proj"),
        );
        assert!(probe(false).unwrap().is_none());
        assert!(probe(true).unwrap().is_none());
    }

    #[test]
    fn make_follow_probe_ignores_sibling_claimed_and_yields_to_waiting_sibling_then_follows_clear()
    {
        use monitor::discovery::project_dir_name;
        use std::fs;

        let base = std::env::temp_dir().join(format!(
            "agent-manager-follow-claims-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let claude_root = base.join("claude");
        let project = base.join("repo");
        fs::create_dir_all(&project).unwrap();
        let proj_dir = claude_root
            .join("projects")
            .join(project_dir_name(&project.to_string_lossy()));
        fs::create_dir_all(&proj_dir).unwrap();

        fs::write(
            proj_dir.join("sess-a.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"a\"}}\n",
        )
        .unwrap();

        let tracker = Rc::new(RefCell::new(FollowTracker::new(
            Some(claude_root),
            None,
            None,
            SourceChoice::Claude,
            project,
            &[],
            Some("sess-a"),
            now_epoch_ms(),
        )));

        let claims_state = Rc::new(RefCell::new(launch::SiblingPaneClaims::default()));
        let pinned_ids = Rc::new(RefCell::new(Vec::<String>::new()));

        let claims_ref = claims_state.clone();
        let pinned_ref = pinned_ids.clone();
        let mut probe = make_follow_probe_with_claims(
            Some(tracker.clone()),
            move || claims_ref.borrow().clone(),
            move |sid| pinned_ref.borrow_mut().push(sid.to_owned()),
        );

        // 1. Sibling pane launches `sess-b` and claims it: Pane 1 must ignore `sess-b`.
        claims_state
            .borrow_mut()
            .claimed_sessions
            .insert("sess-b".to_owned());
        fs::write(
            proj_dir.join("sess-b.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"b\"}}\n",
        )
        .unwrap();
        assert!(probe(true).unwrap().is_none());
        assert!(tracker.borrow().seen_sessions().contains("sess-b"));
        assert!(pinned_ids.borrow().is_empty());

        // 2. Sibling pane is still waiting (`--wait-new`) when `sess-c` appears: Pane 1 yields
        //    (`unsee`), then once sibling claims `sess-c`, Pane 1 permanently ignores it.
        claims_state.borrow_mut().has_waiting_sibling_in_project = true;
        fs::write(
            proj_dir.join("sess-c.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"c\"}}\n",
        )
        .unwrap();
        assert!(probe(true).unwrap().is_none());
        assert!(
            !tracker.borrow().seen_sessions().contains("sess-c"),
            "yielding to waiting sibling should unsee candidate"
        );

        // Waiting sibling claims `sess-c` and clears waiting flag.
        {
            let mut st = claims_state.borrow_mut();
            st.has_waiting_sibling_in_project = false;
            st.claimed_sessions.insert("sess-c".to_owned());
        }
        assert!(probe(true).unwrap().is_none());
        assert!(tracker.borrow().seen_sessions().contains("sess-c"));
        assert!(pinned_ids.borrow().is_empty());

        // 3. Genuine `/clear` creates unclaimed `sess-d` with no waiting sibling -> attaches & pins!
        fs::write(
            proj_dir.join("sess-d.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"d\"}}\n",
        )
        .unwrap();
        let attached = probe(true)
            .unwrap()
            .expect("should follow genuine unclaimed /clear session");
        drop(attached);
        assert_eq!(*pinned_ids.borrow(), vec!["sess-d".to_owned()]);

        let _ = fs::remove_dir_all(&base);
    }
}
