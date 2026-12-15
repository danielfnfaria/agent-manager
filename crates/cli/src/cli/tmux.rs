use super::{
    ArgCursor, Command, DEFAULT_MD_POPUP_HEIGHT, DEFAULT_MD_POPUP_WIDTH, DEFAULT_POPUP_HEIGHT,
    DEFAULT_POPUP_WIDTH, DEFAULT_STATUS_MAX_DOTS, DEFAULT_TERM_DOUBLE_ESC_MS,
    DEFAULT_TERM_POPUP_HEIGHT, DEFAULT_TERM_POPUP_WIDTH, StatusColorMode, TMUX_OPEN_USAGE,
    TMUX_POPUP_USAGE, TMUX_STATUS_USAGE, TMUX_TERM_USAGE, TMUX_TOGGLE_USAGE, TmuxOpenOptions,
    TmuxPopupOptions, TmuxStatusOptions, TmuxTermDisarmEscape, TmuxTermOptions,
};
use monitor::discovery::SourceChoice;
use std::path::PathBuf;

pub(super) fn parse_tmux_toggle(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(first) = args.next() else {
        return Ok(Command::TmuxToggle(None));
    };
    if first == "-h" || first == "--help" {
        return Ok(Command::Help);
    }
    if first.starts_with('-') {
        return Err(format!(
            "unknown tmux-toggle option: {first}\n{TMUX_TOGGLE_USAGE}"
        ));
    }
    if first.trim().is_empty() {
        return Err(format!("pane ID cannot be empty\n{TMUX_TOGGLE_USAGE}"));
    }
    if let Some(extra) = args.next() {
        return Err(format!("unexpected argument: {extra}\n{TMUX_TOGGLE_USAGE}"));
    }
    Ok(Command::TmuxToggle(Some(first)))
}

pub(super) fn parse_tmux_popup(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, TMUX_POPUP_USAGE);
    let mut pane_id: Option<String> = None;
    let mut client: Option<String> = None;
    let mut width = DEFAULT_POPUP_WIDTH.to_owned();
    let mut height = DEFAULT_POPUP_HEIGHT.to_owned();

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxPopupHelp),
            "-W" | "--width" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--width", &raw, TMUX_POPUP_USAGE)?;
                width = raw;
            }
            "-H" | "--height" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--height", &raw, TMUX_POPUP_USAGE)?;
                height = raw;
            }
            "-c" | "--client" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    client = Some(raw);
                }
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown tmux-popup option: {other}")));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(cursor.err("pane ID cannot be empty"));
                }
                if pane_id.is_some() {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
                pane_id = Some(positional.to_owned());
            }
        }
    }

    Ok(Command::TmuxPopup(TmuxPopupOptions {
        pane_id,
        client,
        width,
        height,
    }))
}

pub(super) fn parse_tmux_term(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, TMUX_TERM_USAGE);
    let mut pane_id: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut client: Option<String> = None;
    let mut width = DEFAULT_TERM_POPUP_WIDTH.to_owned();
    let mut height = DEFAULT_TERM_POPUP_HEIGHT.to_owned();
    let mut disarm_target: Option<(String, String)> = None;
    let mut socket_path: Option<String> = None;
    let mut delay_ms: u64 = DEFAULT_TERM_DOUBLE_ESC_MS;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxTermHelp),
            "-W" | "--width" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--width", &raw, TMUX_TERM_USAGE)?;
                width = raw;
            }
            "-H" | "--height" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--height", &raw, TMUX_TERM_USAGE)?;
                height = raw;
            }
            "-c" | "--client" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    client = Some(raw);
                }
            }
            "--cwd" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    cwd = Some(PathBuf::from(raw));
                }
            }
            "--disarm-escape" => {
                let session = cursor.require_value("--disarm-escape <SESSION>")?;
                let seq = cursor.require_value("--disarm-escape <SESSION> <SEQ>")?;
                if session.trim().is_empty() || seq.trim().is_empty() {
                    return Err(cursor.err("--disarm-escape requires non-empty SESSION and SEQ"));
                }
                disarm_target = Some((session, seq));
            }
            "--socket" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    socket_path = Some(raw);
                }
            }
            "--delay-ms" => {
                let raw = cursor.require_value(&token)?;
                let parsed = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| *ms <= 10_000)
                    .ok_or_else(|| {
                        cursor.err(format!(
                            "invalid --delay-ms: {raw} (expected integer 0..=10000)"
                        ))
                    })?;
                delay_ms = parsed;
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown tmux-term option: {other}")));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(cursor.err("pane ID cannot be empty"));
                }
                if pane_id.is_some() {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
                pane_id = Some(positional.to_owned());
            }
        }
    }

    let disarm_escape = disarm_target.map(|(session_name, seq)| TmuxTermDisarmEscape {
        session_name,
        seq,
        socket_path,
        delay_ms,
    });

    Ok(Command::TmuxTerm(TmuxTermOptions {
        pane_id,
        cwd,
        client,
        width,
        height,
        disarm_escape,
    }))
}

fn validate_popup_dimension(flag: &str, text: &str, usage: &str) -> Result<(), String> {
    let digits = text.strip_suffix('%').unwrap_or(text);
    let parsed = digits.parse::<u16>().ok().filter(|n| *n > 0);
    let valid = match (parsed, text.ends_with('%')) {
        (Some(n), true) => n <= 100,
        (Some(_), false) => true,
        (None, _) => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid {flag}: {text} (expected positive integer or 1%..100%)\n{usage}"
        ))
    }
}

pub(super) fn parse_tmux_open(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, TMUX_OPEN_USAGE);
    let mut hyperlink: Option<String> = None;
    let mut word: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut client: Option<String> = None;
    let mut width = DEFAULT_MD_POPUP_WIDTH.to_owned();
    let mut height = DEFAULT_MD_POPUP_HEIGHT.to_owned();

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxOpenHelp),
            "--hyperlink" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    hyperlink = Some(raw);
                }
            }
            "--word" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    word = Some(raw);
                }
            }
            "--cwd" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    cwd = Some(PathBuf::from(raw));
                }
            }
            "-W" | "--width" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--width", &raw, TMUX_OPEN_USAGE)?;
                width = raw;
            }
            "-H" | "--height" => {
                let raw = cursor.require_value(&token)?;
                validate_popup_dimension("--height", &raw, TMUX_OPEN_USAGE)?;
                height = raw;
            }
            "-c" | "--client" => {
                let raw = cursor.require_value(&token)?;
                if !raw.trim().is_empty() {
                    client = Some(raw);
                }
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown tmux-open option: {other}")));
            }
            positional => {
                if !positional.trim().is_empty() && word.is_none() {
                    word = Some(positional.to_owned());
                } else {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
            }
        }
    }

    Ok(Command::TmuxOpen(TmuxOpenOptions {
        hyperlink,
        word,
        cwd,
        client,
        width,
        height,
    }))
}

pub(super) fn parse_tmux_status(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, TMUX_STATUS_USAGE);
    let mut pane_id: Option<String> = None;
    let mut project: Option<PathBuf> = None;
    let mut source = SourceChoice::Auto;
    let mut root: Option<PathBuf> = None;
    let mut vault: Option<PathBuf> = None;
    let mut color = StatusColorMode::State;
    let mut max_dots = DEFAULT_STATUS_MAX_DOTS;
    let mut show_session = true;
    let mut show_memory = true;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::TmuxStatusHelp),
            "--pane" => {
                let raw = cursor.require_value("--pane")?;
                if !raw.trim().is_empty() {
                    pane_id = Some(raw);
                }
            }
            "--project" => {
                let raw = cursor.require_value("--project")?;
                if !raw.trim().is_empty() {
                    project = Some(PathBuf::from(raw));
                }
            }
            "--source" => {
                source =
                    parse_source_with_usage(&cursor.require_value("--source")?, TMUX_STATUS_USAGE)?;
            }
            "--root" => {
                root = Some(PathBuf::from(cursor.require_value("--root")?));
            }
            "--vault" => {
                let raw = cursor.require_value("--vault")?;
                if !raw.trim().is_empty() {
                    vault = Some(PathBuf::from(raw));
                }
            }
            "--color" => {
                color = parse_status_color(&cursor.require_value("--color")?)?;
            }
            "--max-dots" => {
                max_dots = cursor.require_positive_u16("--max-dots")? as usize;
            }
            "--no-session" => show_session = false,
            "--no-memory" => show_memory = false,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown tmux-status option: {other}")));
            }
            other => {
                return Err(cursor.err(format!("unexpected argument: {other}")));
            }
        }
    }

    Ok(Command::TmuxStatus(TmuxStatusOptions {
        pane_id,
        project,
        current_dir,
        source,
        root,
        vault,
        color,
        max_dots,
        show_session,
        show_memory,
    }))
}

fn parse_status_color(text: &str) -> Result<StatusColorMode, String> {
    match text {
        "state" => Ok(StatusColorMode::State),
        "model" => Ok(StatusColorMode::Model),
        "none" => Ok(StatusColorMode::None),
        _ => Err(format!(
            "invalid --color: {text} (expected state, model, or none)\n{TMUX_STATUS_USAGE}"
        )),
    }
}

fn parse_source_with_usage(text: &str, usage: &str) -> Result<SourceChoice, String> {
    match text {
        "auto" => Ok(SourceChoice::Auto),
        "claude" => Ok(SourceChoice::Claude),
        "antigravity" | "agy" => Ok(SourceChoice::Antigravity),
        "opencode" => Ok(SourceChoice::OpenCode),
        "codex" => Ok(SourceChoice::Codex),
        _ => Err(format!(
            "invalid --source: {text} (expected auto, claude, antigravity, opencode, or codex)\n{usage}"
        )),
    }
}
