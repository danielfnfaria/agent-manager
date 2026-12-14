use super::{
    ArgCursor, Command, DEFAULT_LAUNCH_LOG_LINES, LAUNCH_USAGE, LaunchAgent, LaunchOptions,
    parse_positive_u16,
};
use std::path::PathBuf;

struct LaunchBuilder {
    height: Option<u16>,
    auto_resize: bool,
    no_follow: bool,
    boxes_only: bool,
    in_place: bool,
    new_window: bool,
    toggle_key: Option<String>,
    no_toggle_key: bool,
    popup_key: Option<String>,
    no_popup_key: bool,
    term_key: Option<String>,
    no_term_key: bool,
    status_key: Option<String>,
    no_status_key: bool,
    session_name: Option<String>,
    log_lines: u16,
    explicit_tmux_status: bool,
    no_tmux_status: bool,
    enable_memory: bool,
    disable_memory: bool,
    vault: Option<PathBuf>,
    dry_run: bool,
    agent: Option<LaunchAgent>,
}

impl Default for LaunchBuilder {
    fn default() -> Self {
        Self {
            height: None,
            auto_resize: true,
            no_follow: false,
            boxes_only: false,
            in_place: false,
            new_window: false,
            toggle_key: None,
            no_toggle_key: false,
            popup_key: None,
            no_popup_key: false,
            term_key: None,
            no_term_key: false,
            status_key: None,
            no_status_key: false,
            session_name: None,
            log_lines: DEFAULT_LAUNCH_LOG_LINES,
            explicit_tmux_status: false,
            no_tmux_status: false,
            enable_memory: false,
            disable_memory: false,
            vault: None,
            dry_run: false,
            agent: None,
        }
    }
}

enum LaunchTokenResult {
    Continue,
    Help,
    AgentFound,
}

impl LaunchBuilder {
    fn apply_token<I: Iterator<Item = String>>(
        &mut self,
        token: &str,
        cursor: &mut ArgCursor<I>,
    ) -> Result<LaunchTokenResult, String> {
        match token {
            "-h" | "--help" => return Ok(LaunchTokenResult::Help),
            "-H" | "--height" => {
                let raw = cursor.require_value(token)?;
                self.height = Some(parse_positive_u16("--height", &raw, LAUNCH_USAGE)?);
                self.auto_resize = false;
            }
            "--no-auto-resize" => self.auto_resize = false,
            "--no-follow" => self.no_follow = true,
            "--boxes-only" => self.boxes_only = true,
            "--in-place" | "--here" => self.in_place = true,
            "-w" | "--new-window" => self.new_window = true,
            "--toggle-key" => self.toggle_key = Some(cursor.require_non_empty("--toggle-key")?),
            "--no-toggle-key" => self.no_toggle_key = true,
            "--popup-key" => self.popup_key = Some(cursor.require_non_empty("--popup-key")?),
            "--no-popup-key" => self.no_popup_key = true,
            "--term-key" => self.term_key = Some(cursor.require_non_empty("--term-key")?),
            "--no-term-key" => self.no_term_key = true,
            "--status-key" => self.status_key = Some(cursor.require_non_empty("--status-key")?),
            "--no-status-key" => self.no_status_key = true,
            "--session-name" => {
                self.session_name = Some(cursor.require_non_empty("--session-name")?);
            }
            "--log-lines" => self.log_lines = cursor.require_positive_u16("--log-lines")?,
            "--tmux-status" => self.explicit_tmux_status = true,
            "--no-tmux-status" => self.no_tmux_status = true,
            "--memory" => self.enable_memory = true,
            "--no-memory" => self.disable_memory = true,
            "--vault" => self.vault = Some(cursor.require_path("--vault")?),
            "--dry-run" => self.dry_run = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown launch option: {other}")));
            }
            agent_name => {
                let parsed = LaunchAgent::parse(agent_name).ok_or_else(|| {
                    cursor.err(format!(
                        "unknown agent: {agent_name} (expected claude, agy, antigravity, opencode, or codex)"
                    ))
                })?;
                self.agent = Some(parsed);
                return Ok(LaunchTokenResult::AgentFound);
            }
        }
        Ok(LaunchTokenResult::Continue)
    }

    fn validate(&self) -> Result<LaunchAgent, String> {
        let conflicts = [
            (
                self.in_place && self.new_window,
                "--in-place cannot be combined with --new-window",
            ),
            (
                self.toggle_key.is_some() && self.no_toggle_key,
                "--toggle-key cannot be combined with --no-toggle-key",
            ),
            (
                self.popup_key.is_some() && self.no_popup_key,
                "--popup-key cannot be combined with --no-popup-key",
            ),
            (
                self.term_key.is_some() && self.no_term_key,
                "--term-key cannot be combined with --no-term-key",
            ),
            (
                self.status_key.is_some() && self.no_status_key,
                "--status-key cannot be combined with --no-status-key",
            ),
            (
                self.explicit_tmux_status && self.no_tmux_status,
                "--tmux-status cannot be combined with --no-tmux-status",
            ),
            (
                self.enable_memory && self.disable_memory,
                "--memory cannot be combined with --no-memory",
            ),
        ];
        for (conflict, message) in conflicts {
            if conflict {
                return Err(format!("{message}\n{LAUNCH_USAGE}"));
            }
        }
        self.agent.ok_or_else(|| {
            format!(
                "missing agent to launch (expected claude, agy, antigravity, opencode, or codex)\n{LAUNCH_USAGE}"
            )
        })
    }

    fn finish(
        self,
        agent: LaunchAgent,
        agent_args: Vec<String>,
        current_dir: PathBuf,
    ) -> LaunchOptions {
        let memory = if self.enable_memory {
            Some(true)
        } else if self.disable_memory {
            Some(false)
        } else {
            None
        };
        LaunchOptions {
            agent,
            agent_args,
            current_dir,
            height: self.height,
            auto_resize: self.auto_resize,
            no_follow: self.no_follow,
            boxes_only: self.boxes_only,
            in_place: self.in_place,
            new_window: self.new_window,
            toggle_key: self.toggle_key,
            no_toggle_key: self.no_toggle_key,
            popup_key: self.popup_key,
            no_popup_key: self.no_popup_key,
            term_key: self.term_key,
            no_term_key: self.no_term_key,
            status_key: self.status_key,
            no_status_key: self.no_status_key,
            session_name: self.session_name,
            log_lines: self.log_lines,
            tmux_status: !self.no_tmux_status,
            memory,
            vault: self.vault,
            dry_run: self.dry_run,
        }
    }
}

pub(super) fn parse_launch(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, LAUNCH_USAGE);
    let mut builder = LaunchBuilder::default();

    while let Some(token) = cursor.next_arg() {
        match builder.apply_token(&token, &mut cursor)? {
            LaunchTokenResult::Continue => {}
            LaunchTokenResult::Help => return Ok(Command::LaunchHelp),
            LaunchTokenResult::AgentFound => break,
        }
    }

    let agent = builder.validate()?;

    // Strip a single optional `--` separator right after `<agent>`, then forward everything verbatim.
    let mut agent_args: Vec<String> = Vec::new();
    let mut remaining = cursor.into_inner();
    if let Some(first) = remaining.next() {
        if first != "--" {
            agent_args.push(first);
        }
        agent_args.extend(remaining);
    }

    Ok(Command::Launch(builder.finish(
        agent,
        agent_args,
        current_dir,
    )))
}
