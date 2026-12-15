use super::*;
use crate::memory_cli::{HandoffCommand, HookCommand};
use ::memory::{InstallAgent, Kind, Scope, SearchScope};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(
        args.iter().map(|a| (*a).to_owned()),
        PathBuf::from("/does/not/exist"),
    )
}

#[test]
fn no_arguments_opens_the_panel() {
    let Ok(Command::Panel(_, opts)) = parse_args(&[]) else {
        panic!("expected panel");
    };
    assert!(!opts.stats);
    assert!(!opts.logs);

    let Ok(Command::Panel(_, opts)) = parse_args(&["--stats"]) else {
        panic!("expected panel");
    };
    assert!(opts.stats);
}

#[test]
fn help_and_version() {
    assert!(matches!(parse_args(&["--help"]), Ok(Command::Help)));
    assert!(matches!(parse_args(&["-h"]), Ok(Command::Help)));
    assert!(matches!(parse_args(&["--version"]), Ok(Command::Version)));
    assert!(matches!(
        parse_args(&["launch", "--help"]),
        Ok(Command::LaunchHelp)
    ));
    assert!(matches!(
        parse_args(&["launch", "-h"]),
        Ok(Command::LaunchHelp)
    ));
}

#[test]
fn headless_with_options() {
    let Ok(Command::Headless(_, c)) = parse_args(&[
        "--headless",
        "--duration",
        "0.5",
        "--interval",
        "100",
        "--quiet",
    ]) else {
        panic!("expected headless");
    };
    assert_eq!(c.duration, Duration::from_millis(500));
    assert_eq!(c.interval, Duration::from_millis(100));
    assert!(!c.per_round);
}

#[test]
fn headless_option_without_headless_is_a_usage_error() {
    let e = parse_args(&["--duration", "1"]).unwrap_err();
    assert!(e.contains("--duration only applies with --headless"), "{e}");
}

#[test]
fn unknown_and_missing_value_bring_the_usage() {
    let e = parse_args(&["--xpto"]).unwrap_err();
    assert!(e.contains("unknown argument: --xpto") && e.contains("usage:"));
    let e = parse_args(&["--root"]).unwrap_err();
    assert!(e.contains("--root requires a value"));
}

#[test]
fn the_help_documents_the_real_options_and_the_configuration() {
    let help = help_text();
    for expected in [
        "launch <agent>",
        "tmux-toggle [PANE_ID]",
        "--auto",
        "--logs",
        "--wait",
        "--wait-new",
        "--follow",
        "--after",
        "--exclude-session",
        "--tmux-auto-resize",
        "--tmux-pane",
        "--tmux-agent-pane",
        "--log-lines",
        "--watch-pid",
        "--headless",
        "--duration",
        "--interval",
        "--no-recompute",
        "--quiet",
        "--stats",
        "--source",
        "--file",
        "--session",
        "--project",
        "--root",
        "--version",
        "frame_rate",
        "default 4",
        "config.toml",
        "XDG_CONFIG_HOME",
        "theme",
        "themes",
        "gemini_pro",
        "gemini_flash",
    ] {
        assert!(help.contains(expected), "missing {expected:?}");
    }
    let lhelp = launch_help_text();
    for expected in [
        "claude",
        "agy, antigravity",
        "opencode",
        "--height",
        "--no-auto-resize",
        "--no-follow",
        "--boxes-only",
        "--new-window",
        "--in-place",
        "--toggle-key",
        "--no-toggle-key",
        "--session-name",
        "--log-lines",
        "--tmux-status",
        "--dry-run",
    ] {
        assert!(lhelp.contains(expected), "launch help missing {expected:?}");
    }
}

#[test]
fn source_flag_parses_known_values_and_rejects_unknown() {
    let Ok(Command::Panel(t, _)) = parse_args(&[]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::Auto);
    assert!(!t.auto);
    let Ok(Command::Panel(t, _)) = parse_args(&["--source", "claude"]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::Claude);
    let Ok(Command::Panel(t, _)) = parse_args(&["--source", "antigravity"]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::Antigravity);
    let Ok(Command::Panel(t, _)) = parse_args(&["--source", "opencode"]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::OpenCode);
    let Ok(Command::Panel(t, _)) = parse_args(&["--source", "codex"]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::Codex);
    let err = parse_args(&["--source", "other"]).unwrap_err();
    assert!(err.contains("invalid source: other"), "{err}");
}

#[test]
fn auto_flag_alone_opens_panel_with_auto_enabled() {
    let Ok(Command::Panel(t, opts)) = parse_args(&["--auto"]) else {
        panic!("expected panel");
    };
    assert!(t.auto);
    assert!(!opts.stats);
    assert_eq!(t.source, SourceChoice::Auto);
    assert_eq!(t.request.current_dir, PathBuf::from("/does/not/exist"));
    assert!(t.request.file.is_none());
    assert!(t.request.session.is_none());
    assert!(t.request.project.is_none());
    assert!(t.root.is_none());
}

#[test]
fn auto_flag_combines_with_source_project_root_stats_and_headless() {
    let Ok(Command::Panel(t, opts)) = parse_args(&[
        "--auto",
        "--source",
        "claude",
        "--project",
        "/tmp/my-repo",
        "--root",
        "/tmp/root",
        "--stats",
    ]) else {
        panic!("expected panel");
    };
    assert!(t.auto);
    assert!(opts.stats);
    assert_eq!(t.source, SourceChoice::Claude);
    assert_eq!(t.request.project, Some(PathBuf::from("/tmp/my-repo")));
    assert_eq!(t.root, Some(PathBuf::from("/tmp/root")));

    let Ok(Command::Headless(t, cfg)) = parse_args(&[
        "--auto",
        "--source",
        "antigravity",
        "--project",
        "/tmp/my-repo",
        "--root",
        "/tmp/root",
        "--headless",
        "--duration",
        "1.5",
        "--interval",
        "250",
        "--no-recompute",
        "--quiet",
    ]) else {
        panic!("expected headless");
    };
    assert!(t.auto);
    assert_eq!(t.source, SourceChoice::Antigravity);
    assert_eq!(t.request.project, Some(PathBuf::from("/tmp/my-repo")));
    assert_eq!(t.root, Some(PathBuf::from("/tmp/root")));
    assert_eq!(cfg.duration, Duration::from_millis(1500));
    assert_eq!(cfg.interval, Duration::from_millis(250));
    assert!(!cfg.recalculate);
    assert!(!cfg.per_round);
}

#[test]
fn auto_flag_rejects_explicit_targets() {
    for (args, expected_fragment) in [
        (&["--auto", "--file", "/tmp/a.jsonl"][..], "--file"),
        (&["--file", "/tmp/a.jsonl", "--auto"][..], "--file"),
        (&["--auto", "--session", "abc-123"][..], "--session"),
        (&["--session", "abc-123", "--auto"][..], "--session"),
        (&["--auto", "abc-123"][..], "positional TARGET"),
        (&["abc-123", "--auto"][..], "positional TARGET"),
    ] {
        let err = parse_args(args).unwrap_err();
        assert!(
            err.contains("--auto cannot be combined with")
                && err.contains(expected_fragment)
                && err.contains("usage: agent-manager"),
            "args={args:?} err={err}"
        );
    }
}

#[test]
fn panel_waiting_and_tmux_flags_parse() {
    let Ok(Command::Panel(t, opts)) = parse_args(&[
        "--source",
        "antigravity",
        "--project",
        "/tmp/p",
        "--logs",
        "--wait-new",
        "--after",
        "1700000000000",
        "--exclude-session",
        "s1",
        "--exclude-session",
        "s2",
        "--tmux-auto-resize",
        "--tmux-pane",
        "%42",
        "--tmux-agent-pane",
        "%41",
        "--log-lines",
        "6",
        "--watch-pid",
        "12345",
    ]) else {
        panic!("expected panel");
    };
    assert_eq!(t.source, SourceChoice::Antigravity);
    assert_eq!(t.request.project, Some(PathBuf::from("/tmp/p")));
    assert!(opts.logs);
    assert!(opts.wait_new);
    assert_eq!(opts.after_ms, Some(1_700_000_000_000));
    assert_eq!(opts.exclude_sessions, vec!["s1", "s2"]);
    assert!(opts.tmux_auto_resize);
    assert_eq!(opts.tmux_pane.as_deref(), Some("%42"));
    assert_eq!(opts.tmux_agent_pane.as_deref(), Some("%41"));
    assert_eq!(opts.log_lines, Some(6));
    assert_eq!(opts.watch_pid, Some(12345));
}

#[test]
fn wait_new_rejects_explicit_targets_and_headless_rejects_panel_flags() {
    let err = parse_args(&["--wait-new", "--session", "abc"]).unwrap_err();
    assert!(
        err.contains("--wait-new cannot be combined with --session"),
        "{err}"
    );

    let err = parse_args(&["--headless", "--logs"]).unwrap_err();
    assert!(err.contains("--logs only applies to the panel"), "{err}");

    let err = parse_args(&["--headless", "--tmux-auto-resize"]).unwrap_err();
    assert!(
        err.contains("--tmux-auto-resize only applies to the panel"),
        "{err}"
    );

    let err = parse_args(&["--headless", "--tmux-agent-pane", "%1"]).unwrap_err();
    assert!(
        err.contains("--tmux-agent-pane only applies to the panel"),
        "{err}"
    );

    let err = parse_args(&["--tmux-agent-pane", ""]).unwrap_err();
    assert!(err.contains("--tmux-agent-pane cannot be empty"), "{err}");
}

#[test]
fn launch_parses_all_agents_options_and_forwards_args() {
    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.agent, LaunchAgent::Claude);
    assert!(o.agent_args.is_empty());
    assert_eq!(o.height, None);
    assert!(o.auto_resize);
    assert!(!o.no_follow);
    assert!(!o.boxes_only);
    assert!(!o.in_place);
    assert!(!o.new_window);
    assert_eq!(o.toggle_key, None);
    assert!(!o.no_toggle_key);
    assert_eq!(o.popup_key, None);
    assert!(!o.no_popup_key);
    assert_eq!(o.status_key, None);
    assert!(!o.no_status_key);
    assert_eq!(o.log_lines, DEFAULT_LAUNCH_LOG_LINES);
    assert!(o.tmux_status);
    assert!(!o.dry_run);

    let Ok(Command::Launch(o)) = parse_args(&[
        "launch",
        "-H",
        "12",
        "--boxes-only",
        "--here",
        "--session-name",
        "dev",
        "--log-lines",
        "4",
        "--tmux-status",
        "--dry-run",
        "agy",
        "--",
        "--model",
        "gemini-4-neon-high",
        "--help",
    ]) else {
        panic!("expected launch");
    };
    assert_eq!(o.agent, LaunchAgent::Antigravity);
    assert_eq!(o.height, Some(12));
    assert!(!o.auto_resize);
    assert!(o.boxes_only);
    assert!(o.in_place);
    assert_eq!(o.session_name.as_deref(), Some("dev"));
    assert_eq!(o.log_lines, 4);
    assert!(o.tmux_status);
    assert!(o.dry_run);
    assert_eq!(
        o.agent_args,
        vec!["--model", "gemini-4-neon-high", "--help"]
    );

    // Forwarding without `--` stops parsing at `<agent>` and passes everything verbatim.
    let Ok(Command::Launch(o)) = parse_args(&[
        "launch",
        "--no-auto-resize",
        "opencode",
        "--session",
        "ses_123",
        "--height",
        "99",
    ]) else {
        panic!("expected launch");
    };
    assert_eq!(o.agent, LaunchAgent::OpenCode);
    assert!(!o.auto_resize);
    assert_eq!(o.height, None);
    assert_eq!(o.agent_args, vec!["--session", "ses_123", "--height", "99"]);

    // `antigravity` alias maps to Antigravity (`agy`).
    let Ok(Command::Launch(o)) = parse_args(&["launch", "antigravity"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.agent, LaunchAgent::Antigravity);
    assert_eq!(o.agent.binary_name(), "agy");

    // `--no-tmux-status` disables status bar; after `<agent>` is forwarded verbatim.
    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-tmux-status", "claude"]) else {
        panic!("expected launch");
    };
    assert!(!o.tmux_status);
    assert!(o.agent_args.is_empty());

    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--no-tmux-status"]) else {
        panic!("expected launch");
    };
    assert!(o.tmux_status);
    assert_eq!(o.agent_args, vec!["--no-tmux-status"]);

    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--tmux-status"]) else {
        panic!("expected launch");
    };
    assert!(o.tmux_status);
    assert_eq!(o.agent_args, vec!["--tmux-status"]);

    // `--no-follow` before `<agent>` sets `no_follow = true`; after `<agent>` is forwarded.
    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-follow", "claude"]) else {
        panic!("expected launch");
    };
    assert!(o.no_follow);
    assert!(o.agent_args.is_empty());

    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--no-follow"]) else {
        panic!("expected launch");
    };
    assert!(!o.no_follow);
    assert_eq!(o.agent_args, vec!["--no-follow"]);

    // `-w` / `--new-window`, `--toggle-key`, and `--no-toggle-key` before vs after `<agent>`.
    let Ok(Command::Launch(o)) =
        parse_args(&["launch", "-w", "--toggle-key", "M-m", "claude", "-w"])
    else {
        panic!("expected launch");
    };
    assert!(o.new_window);
    assert!(!o.in_place);
    assert_eq!(o.toggle_key.as_deref(), Some("M-m"));
    assert!(!o.no_toggle_key);
    assert_eq!(o.agent_args, vec!["-w"]);

    let Ok(Command::Launch(o)) =
        parse_args(&["launch", "--new-window", "--no-toggle-key", "opencode"])
    else {
        panic!("expected launch");
    };
    assert!(o.new_window);
    assert!(o.no_toggle_key);
    assert_eq!(o.toggle_key, None);
}

#[test]
fn launch_validates_missing_or_unknown_agent_and_options() {
    let err = parse_args(&["launch"]).unwrap_err();
    assert!(err.contains("missing agent"), "{err}");

    let err = parse_args(&["launch", "--boxes-only"]).unwrap_err();
    assert!(err.contains("missing agent"), "{err}");

    let Ok(Command::Launch(o)) = parse_args(&["launch", "codex", "-m", "gpt-6.3-astra"]) else {
        panic!("expected launch codex");
    };
    assert_eq!(o.agent, LaunchAgent::Codex);
    assert_eq!(o.agent_args, vec!["-m", "gpt-6.3-astra"]);

    let err = parse_args(&["launch", "aider"]).unwrap_err();
    assert!(err.contains("unknown agent: aider"), "{err}");

    let err = parse_args(&["launch", "--bogus", "claude"]).unwrap_err();
    assert!(err.contains("unknown launch option: --bogus"), "{err}");

    let err = parse_args(&["launch", "--height", "0", "claude"]).unwrap_err();
    assert!(err.contains("invalid --height"), "{err}");

    let err = parse_args(&["launch", "--in-place", "--new-window", "claude"]).unwrap_err();
    assert!(
        err.contains("--in-place cannot be combined with --new-window"),
        "{err}"
    );

    let err = parse_args(&["launch", "--here", "-w", "claude"]).unwrap_err();
    assert!(
        err.contains("--in-place cannot be combined with --new-window"),
        "{err}"
    );

    let err =
        parse_args(&["launch", "--toggle-key", "a", "--no-toggle-key", "claude"]).unwrap_err();
    assert!(
        err.contains("--toggle-key cannot be combined with --no-toggle-key"),
        "{err}"
    );

    let err = parse_args(&["launch", "--toggle-key", "  ", "claude"]).unwrap_err();
    assert!(err.contains("--toggle-key cannot be empty"), "{err}");
}

#[test]
fn tmux_toggle_subcommand_parses_optional_pane_id_and_validates() {
    assert!(matches!(
        parse_args(&["tmux-toggle"]),
        Ok(Command::TmuxToggle(None))
    ));
    let Ok(Command::TmuxToggle(pane)) = parse_args(&["tmux-toggle", "%42"]) else {
        panic!("expected tmux-toggle");
    };
    assert_eq!(pane.as_deref(), Some("%42"));

    assert!(matches!(
        parse_args(&["tmux-toggle", "--help"]),
        Ok(Command::Help)
    ));

    let err = parse_args(&["tmux-toggle", "--bogus"]).unwrap_err();
    assert!(err.contains("unknown tmux-toggle option"), "{err}");

    let err = parse_args(&["tmux-toggle", ""]).unwrap_err();
    assert!(err.contains("pane ID cannot be empty"), "{err}");

    let err = parse_args(&["tmux-toggle", "%1", "%2"]).unwrap_err();
    assert!(err.contains("unexpected argument: %2"), "{err}");
}

#[test]
fn launch_popup_key_flags_parse_and_validate() {
    let Ok(Command::Launch(o)) = parse_args(&["launch", "--popup-key", "p", "claude"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.popup_key.as_deref(), Some("p"));
    assert!(!o.no_popup_key);

    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-popup-key", "agy"]) else {
        panic!("expected launch");
    };
    assert!(o.no_popup_key);
    assert_eq!(o.popup_key, None);

    let err = parse_args(&["launch", "--popup-key", "A", "--no-popup-key", "claude"]).unwrap_err();
    assert!(
        err.contains("--popup-key cannot be combined with --no-popup-key"),
        "{err}"
    );

    let err = parse_args(&["launch", "--popup-key", "  ", "claude"]).unwrap_err();
    assert!(err.contains("--popup-key cannot be empty"), "{err}");

    // `--status-key`, `--no-status-key`, and `--tmux-status` / `--no-tmux-status` conflict.
    let Ok(Command::Launch(o)) = parse_args(&["launch", "--status-key", "S", "claude"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.status_key.as_deref(), Some("S"));
    assert!(!o.no_status_key);

    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-status-key", "agy"]) else {
        panic!("expected launch");
    };
    assert!(o.no_status_key);
    assert_eq!(o.status_key, None);

    let err =
        parse_args(&["launch", "--status-key", "b", "--no-status-key", "claude"]).unwrap_err();
    assert!(
        err.contains("--status-key cannot be combined with --no-status-key"),
        "{err}"
    );

    let err = parse_args(&["launch", "--status-key", "  ", "claude"]).unwrap_err();
    assert!(err.contains("--status-key cannot be empty"), "{err}");

    // `--term-key` and `--no-term-key`.
    let Ok(Command::Launch(o)) = parse_args(&["launch", "--term-key", "T", "claude"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.term_key.as_deref(), Some("T"));
    assert!(!o.no_term_key);

    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-term-key", "agy"]) else {
        panic!("expected launch");
    };
    assert!(o.no_term_key);
    assert_eq!(o.term_key, None);

    let err = parse_args(&["launch", "--term-key", "t", "--no-term-key", "claude"]).unwrap_err();
    assert!(
        err.contains("--term-key cannot be combined with --no-term-key"),
        "{err}"
    );

    let err = parse_args(&["launch", "--term-key", "  ", "claude"]).unwrap_err();
    assert!(err.contains("--term-key cannot be empty"), "{err}");

    let err = parse_args(&["launch", "--tmux-status", "--no-tmux-status", "claude"]).unwrap_err();
    assert!(
        err.contains("--tmux-status cannot be combined with --no-tmux-status"),
        "{err}"
    );
}

#[test]
fn tmux_popup_subcommand_parses_options_and_validates() {
    let Ok(Command::TmuxPopup(o)) = parse_args(&["tmux-popup"]) else {
        panic!("expected tmux-popup");
    };
    assert_eq!(o.pane_id, None);
    assert_eq!(o.client, None);
    assert_eq!(o.width, DEFAULT_POPUP_WIDTH);
    assert_eq!(o.height, DEFAULT_POPUP_HEIGHT);

    let Ok(Command::TmuxPopup(o)) = parse_args(&[
        "tmux-popup",
        "-W",
        "80%",
        "-H",
        "18",
        "-c",
        "/dev/ttys003",
        "%12",
    ]) else {
        panic!("expected tmux-popup");
    };
    assert_eq!(o.width, "80%");
    assert_eq!(o.height, "18");
    assert_eq!(o.client.as_deref(), Some("/dev/ttys003"));
    assert_eq!(o.pane_id.as_deref(), Some("%12"));

    assert!(matches!(
        parse_args(&["tmux-popup", "--help"]),
        Ok(Command::TmuxPopupHelp)
    ));

    let err = parse_args(&["tmux-popup", "--width", "0%"]).unwrap_err();
    assert!(err.contains("invalid --width"), "{err}");

    let err = parse_args(&["tmux-popup", "--height", "120%"]).unwrap_err();
    assert!(err.contains("invalid --height"), "{err}");

    let err = parse_args(&["tmux-popup", "%1", "%2"]).unwrap_err();
    assert!(err.contains("unexpected argument: %2"), "{err}");
}

#[test]
fn tmux_status_subcommand_parses_options_and_validates() {
    let Ok(Command::TmuxStatus(o)) = parse_args(&["tmux-status"]) else {
        panic!("expected tmux-status");
    };
    assert_eq!(o.pane_id, None);
    assert_eq!(o.project, None);
    assert_eq!(o.source, SourceChoice::Auto);
    assert_eq!(o.vault, None);
    assert_eq!(o.color, StatusColorMode::State);
    assert_eq!(o.max_dots, DEFAULT_STATUS_MAX_DOTS);
    assert!(o.show_session);
    assert!(o.show_memory);

    let Ok(Command::TmuxStatus(o)) = parse_args(&[
        "tmux-status",
        "--pane",
        "%7",
        "--project",
        "/tmp/repo",
        "--source",
        "agy",
        "--vault",
        "/tmp/vault",
        "--color",
        "model",
        "--max-dots",
        "6",
        "--no-session",
        "--no-memory",
    ]) else {
        panic!("expected tmux-status");
    };
    assert_eq!(o.pane_id.as_deref(), Some("%7"));
    assert_eq!(o.project, Some(PathBuf::from("/tmp/repo")));
    assert_eq!(o.source, SourceChoice::Antigravity);
    assert_eq!(o.vault, Some(PathBuf::from("/tmp/vault")));
    assert_eq!(o.color, StatusColorMode::Model);
    assert_eq!(o.max_dots, 6);
    assert!(!o.show_session);
    assert!(!o.show_memory);

    assert!(matches!(
        parse_args(&["tmux-status", "-h"]),
        Ok(Command::TmuxStatusHelp)
    ));

    let err = parse_args(&["tmux-status", "--color", "rainbow"]).unwrap_err();
    assert!(err.contains("invalid --color"), "{err}");

    let err = parse_args(&["tmux-status", "--max-dots", "0"]).unwrap_err();
    assert!(err.contains("invalid --max-dots"), "{err}");

    let err = parse_args(&["tmux-status", "--bogus"]).unwrap_err();
    assert!(err.contains("unknown tmux-status option"), "{err}");
}

#[test]
fn positional_target_still_works_for_non_launch_first_arg() {
    let Ok(Command::Panel(t, _)) = parse_args(&["ses_abc123"]) else {
        panic!("expected panel");
    };
    assert_eq!(t.request.session.as_deref(), Some("ses_abc123"));
}

#[test]
fn panel_boxes_only_parses_and_rejects_logs_conflict() {
    let Ok(Command::Panel(_, opts)) = parse_args(&["--boxes-only"]) else {
        panic!("expected panel");
    };
    assert!(opts.boxes_only);
    assert!(!opts.logs);

    let err = parse_args(&["--logs", "--boxes-only"]).unwrap_err();
    assert!(
        err.contains("--logs cannot be combined with --boxes-only"),
        "{err}"
    );

    let err = parse_args(&["--headless", "--boxes-only"]).unwrap_err();
    assert!(
        err.contains("--boxes-only only applies to the panel"),
        "{err}"
    );
}

#[test]
fn panel_follow_parses_and_rejects_headless() {
    let Ok(Command::Panel(_, opts)) = parse_args(&[]) else {
        panic!("expected panel");
    };
    assert!(!opts.follow);

    let Ok(Command::Panel(t, opts)) = parse_args(&[
        "--source",
        "claude",
        "--project",
        "/tmp/proj",
        "--session",
        "11111111-2222-4333-8444-555555555555",
        "--wait",
        "--follow",
    ]) else {
        panic!("expected panel");
    };
    assert!(opts.follow);
    assert!(opts.wait);
    assert_eq!(t.source, SourceChoice::Claude);
    assert_eq!(
        t.request.session.as_deref(),
        Some("11111111-2222-4333-8444-555555555555")
    );

    let Ok(Command::Panel(t, opts)) = parse_args(&["--auto", "--follow"]) else {
        panic!("expected panel");
    };
    assert!(t.auto);
    assert!(opts.follow);

    let err = parse_args(&["--headless", "--follow"]).unwrap_err();
    assert!(err.contains("--follow only applies to the panel"), "{err}");
}

#[test]
fn launch_memory_and_vault_flags_parse_and_validate() {
    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.memory, None);
    assert_eq!(o.vault, None);

    let Ok(Command::Launch(o)) =
        parse_args(&["launch", "--memory", "--vault", "/tmp/my-vault", "claude"])
    else {
        panic!("expected launch");
    };
    assert_eq!(o.memory, Some(true));
    assert_eq!(o.vault, Some(PathBuf::from("/tmp/my-vault")));

    let Ok(Command::Launch(o)) = parse_args(&["launch", "--no-memory", "agy"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.memory, Some(false));
    assert_eq!(o.vault, None);

    // Flags after `<agent>` are forwarded verbatim, not parsed by launch.
    let Ok(Command::Launch(o)) = parse_args(&["launch", "claude", "--memory"]) else {
        panic!("expected launch");
    };
    assert_eq!(o.memory, None);
    assert_eq!(o.agent_args, vec!["--memory"]);

    let err = parse_args(&["launch", "--memory", "--no-memory", "claude"]).unwrap_err();
    assert!(
        err.contains("--memory cannot be combined with --no-memory"),
        "{err}"
    );

    let err = parse_args(&["launch", "--vault", "  ", "claude"]).unwrap_err();
    assert!(err.contains("--vault cannot be empty"), "{err}");
}

#[test]
fn mcp_and_memory_subcommands_parse_and_validate() {
    assert!(matches!(
        parse_args(&["mcp", "--help"]),
        Ok(Command::McpHelp)
    ));
    assert!(matches!(
        parse_args(&["memory", "--help"]),
        Ok(Command::MemoryHelp)
    ));
    assert!(matches!(
        parse_args(&["memory", "mcp", "-h"]),
        Ok(Command::McpHelp)
    ));

    let Ok(Command::Mcp(opts)) = parse_args(&[
        "mcp",
        "--project",
        "/tmp/repo",
        "--vault",
        "/tmp/vault",
        "--require-env",
        "ENABLE_MEM",
    ]) else {
        panic!("expected mcp");
    };
    assert_eq!(opts.project_dir, PathBuf::from("/tmp/repo"));
    assert_eq!(opts.vault_dir, Some(PathBuf::from("/tmp/vault")));
    assert_eq!(opts.require_env.as_deref(), Some("ENABLE_MEM"));

    let Ok(Command::Memory(MemoryCommand::Mcp(opts))) =
        parse_args(&["memory", "mcp", "--project", "/tmp/repo"])
    else {
        panic!("expected memory mcp");
    };
    assert_eq!(opts.project_dir, PathBuf::from("/tmp/repo"));
    assert_eq!(opts.vault_dir, None);
    assert_eq!(opts.require_env, None);

    let Ok(Command::Memory(MemoryCommand::Brief {
        project_dir,
        vault_dir,
        max_chars,
    })) = parse_args(&["memory", "brief", "--max-chars", "4000"])
    else {
        panic!("expected memory brief");
    };
    assert_eq!(project_dir, PathBuf::from("/does/not/exist"));
    assert_eq!(vault_dir, None);
    assert_eq!(max_chars, 4000);

    let Ok(Command::Memory(MemoryCommand::Search {
        scope,
        limit,
        query,
        ..
    })) = parse_args(&[
        "memory", "search", "--scope", "global", "--limit", "5", "sqlite", "wal",
    ])
    else {
        panic!("expected memory search");
    };
    assert_eq!(scope, SearchScope::Global);
    assert_eq!(limit, 5);
    assert_eq!(query, "sqlite wal");

    let Ok(Command::Memory(MemoryCommand::Write {
        scope,
        kind,
        slug,
        title,
        summary,
        body,
        body_stdin,
        tags,
        links,
        expires_at,
        pinned,
        ..
    })) = parse_args(&[
        "memory",
        "write",
        "--scope",
        "project",
        "--kind",
        "decision",
        "--slug",
        "mcp-stdio",
        "--title",
        "MCP Stdio",
        "--summary",
        "Use stdio JSON-RPC.",
        "--body",
        "Full details.",
        "--tag",
        "mcp",
        "--tag",
        "stdio",
        "--link",
        "project:notes/ref.md",
        "--expires-at",
        "2030-01-01",
        "--pinned",
    ])
    else {
        panic!("expected memory write");
    };
    assert_eq!(scope, Scope::Project);
    assert_eq!(kind, Kind::Decision);
    assert_eq!(slug, "mcp-stdio");
    assert_eq!(title, "MCP Stdio");
    assert_eq!(summary, "Use stdio JSON-RPC.");
    assert_eq!(body.as_deref(), Some("Full details."));
    assert!(!body_stdin);
    assert_eq!(tags, vec!["mcp", "stdio"]);
    assert_eq!(links, vec!["project:notes/ref.md"]);
    assert_eq!(expires_at.as_deref(), Some("2030-01-01"));
    assert!(pinned);

    let Ok(Command::Memory(MemoryCommand::Feedback {
        page_ref,
        verdict,
        note,
        ..
    })) = parse_args(&[
        "memory",
        "feedback",
        "--note",
        "Still accurate",
        "project:decisions/mcp-stdio.md",
        "helpful",
    ])
    else {
        panic!("expected memory feedback");
    };
    assert_eq!(page_ref, "project:decisions/mcp-stdio.md");
    assert_eq!(verdict, ::memory::FeedbackVerdict::Helpful);
    assert_eq!(note.as_deref(), Some("Still accurate"));

    let Ok(Command::Memory(MemoryCommand::Prune {
        scope,
        checkpoint_max_age_days,
        dry_run,
        ..
    })) = parse_args(&[
        "memory",
        "prune",
        "--scope",
        "project",
        "--checkpoint-days",
        "14",
        "--dry-run",
    ])
    else {
        panic!("expected memory prune");
    };
    assert_eq!(scope, SearchScope::Project);
    assert_eq!(checkpoint_max_age_days, 14);
    assert!(dry_run);

    let err = parse_args(&[
        "memory",
        "write",
        "--kind",
        "note",
        "--slug",
        "a",
        "--title",
        "A",
        "--summary",
        "S",
        "--body",
        "B",
        "--body-stdin",
    ])
    .unwrap_err();
    assert!(
        err.contains("--body cannot be combined with --body-stdin"),
        "{err}"
    );

    let Ok(Command::Memory(MemoryCommand::Handoff(HandoffCommand::Create {
        title,
        summary,
        next_steps,
        files,
        from_agent,
        ..
    }))) = parse_args(&[
        "memory",
        "handoff",
        "create",
        "--title",
        "Finish wiring",
        "--summary",
        "CLI done",
        "--next",
        "Run tests",
        "--next",
        "Check lint",
        "--file",
        "crates/cli/src/cli.rs",
        "--from-agent",
        "claude",
    ])
    else {
        panic!("expected handoff create");
    };
    assert_eq!(title, "Finish wiring");
    assert_eq!(summary, "CLI done");
    assert_eq!(next_steps, vec!["Run tests", "Check lint"]);
    assert_eq!(files, vec!["crates/cli/src/cli.rs"]);
    assert_eq!(from_agent.as_deref(), Some("claude"));

    assert!(matches!(
        parse_args(&["memory", "handoff", "accept"]),
        Ok(Command::Memory(MemoryCommand::Handoff(
            HandoffCommand::Accept { id: None, .. }
        )))
    ));
    assert!(matches!(
        parse_args(&["memory", "handoff", "cancel", "h-123"]),
        Ok(Command::Memory(MemoryCommand::Handoff(
            HandoffCommand::Cancel { id: Some(ref id), .. }
        ))) if id == "h-123"
    ));
    assert!(matches!(
        parse_args(&["memory", "handoff", "list", "--all"]),
        Ok(Command::Memory(MemoryCommand::Handoff(
            HandoffCommand::List { all: true, .. }
        )))
    ));

    let err = parse_args(&["memory"]).unwrap_err();
    assert!(err.contains("missing memory subcommand"), "{err}");

    let err = parse_args(&["memory", "search"]).unwrap_err();
    assert!(err.contains("missing search query"), "{err}");

    let err = parse_args(&["memory", "read"]).unwrap_err();
    assert!(err.contains("missing page reference"), "{err}");

    let err = parse_args(&["memory", "delete"]).unwrap_err();
    assert!(err.contains("missing page reference"), "{err}");

    assert!(help_text().contains("install memory"));
    assert!(help_text().contains("uninstall memory"));
    assert!(help_text().contains("mcp [OPTIONS]"));
    assert!(help_text().contains("memory <subcommand>"));
    assert!(install_help_text().contains("--agent"));
    assert!(install_help_text().contains("--no-permissions"));
    assert!(install_help_text().contains("mcp(agent-memory/*)"));
    assert!(uninstall_help_text().contains("--dry-run"));
    assert!(uninstall_help_text().contains("--no-permissions"));
    assert!(launch_help_text().contains("--memory"));
    assert!(launch_help_text().contains("--no-memory"));
    assert!(launch_help_text().contains("--vault"));
    assert!(mcp_help_text().contains("memory_brief"));
    assert!(memory_help_text().contains("handoff create"));
}

#[test]
fn install_and_uninstall_memory_cli_parsing() {
    let Ok(Command::InstallMemory(opts)) = parse_args(&["install", "memory"]) else {
        panic!("expected InstallMemory");
    };
    assert_eq!(opts.agents, InstallAgent::ALL.to_vec());
    assert_eq!(opts.vault_dir, None);
    assert_eq!(opts.bin_path, None);
    assert!(opts.include_rules);
    assert!(opts.include_permissions);
    assert!(opts.include_hooks);
    assert!(!opts.dry_run);

    let Ok(Command::InstallMemory(opts)) = parse_args(&[
        "install",
        "memory",
        "--agent",
        "agy,claude",
        "--agent",
        "claude",
        "--vault",
        "/tmp/v",
        "--bin",
        "/usr/local/bin/agent-manager",
        "--no-rules",
        "--no-permissions",
        "--no-hooks",
        "--dry-run",
    ]) else {
        panic!("expected InstallMemory with options");
    };
    assert_eq!(
        opts.agents,
        vec![InstallAgent::Antigravity, InstallAgent::Claude]
    );
    assert_eq!(opts.vault_dir, Some(PathBuf::from("/tmp/v")));
    assert_eq!(
        opts.bin_path,
        Some(PathBuf::from("/usr/local/bin/agent-manager"))
    );
    assert!(!opts.include_rules);
    assert!(!opts.include_permissions);
    assert!(!opts.include_hooks);
    assert!(opts.dry_run);

    assert!(matches!(
        parse_args(&["install", "--help"]),
        Ok(Command::InstallHelp)
    ));
    assert!(matches!(
        parse_args(&["install", "memory", "-h"]),
        Ok(Command::InstallHelp)
    ));
    assert!(matches!(
        parse_args(&["uninstall", "--help"]),
        Ok(Command::UninstallHelp)
    ));

    let Ok(Command::UninstallMemory(opts)) = parse_args(&[
        "uninstall",
        "memory",
        "--agent",
        "opencode",
        "--no-permissions",
        "--dry-run",
    ]) else {
        panic!("expected UninstallMemory");
    };
    assert_eq!(opts.agents, vec![InstallAgent::OpenCode]);
    assert!(opts.include_rules);
    assert!(!opts.include_permissions);
    assert!(opts.dry_run);

    let err = parse_args(&["install"]).unwrap_err();
    assert!(err.contains("missing install target"), "{err}");
    let err = parse_args(&["install", "unknown"]).unwrap_err();
    assert!(err.contains("unknown install target"), "{err}");
    let err = parse_args(&["install", "memory", "--agent", "bogus"]).unwrap_err();
    assert!(err.contains("invalid --agent"), "{err}");
    let err = parse_args(&["uninstall", "unknown"]).unwrap_err();
    assert!(err.contains("unknown uninstall target"), "{err}");

    // Passive lifecycle hook CLI parsing.
    assert!(matches!(
        parse_args(&[
            "memory",
            "hook",
            "session-start",
            "--agent",
            "agy",
            "--max-chars",
            "4000"
        ]),
        Ok(Command::Memory(MemoryCommand::Hook(
            HookCommand::SessionStart {
                agent: InstallAgent::Antigravity,
                max_chars: Some(4000),
                ..
            }
        )))
    ));
    assert!(matches!(
        parse_args(&[
            "memory",
            "hook",
            "prompt",
            "--agent",
            "claude",
            "--max-chars",
            "900"
        ]),
        Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Prompt {
            agent: InstallAgent::Claude,
            max_chars: Some(900),
            ..
        })))
    ));
    assert!(matches!(
        parse_args(&["memory", "hook", "tool-use", "--agent", "agy"]),
        Ok(Command::Memory(MemoryCommand::Hook(HookCommand::ToolUse {
            agent: InstallAgent::Antigravity,
            ..
        })))
    ));
    assert!(matches!(
        parse_args(&[
            "memory",
            "hook",
            "capture",
            "--agent",
            "claude",
            "--event",
            "pre-compact"
        ]),
        Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Capture {
            agent: InstallAgent::Claude,
            ref event,
            ..
        }))) if event == "pre-compact"
    ));
}

#[test]
fn tmux_open_parses_options_and_validates() {
    assert!(matches!(
        parse_args(&["tmux-open", "--help"]),
        Ok(Command::TmuxOpenHelp)
    ));
    assert!(tmux_open_help_text().contains("glow"));
    assert!(help_text().contains("tmux-open"));

    let Ok(Command::TmuxOpen(opts)) = parse_args(&[
        "tmux-open",
        "-c",
        "/dev/ttys001",
        "--hyperlink",
        "file:///tmp/README.MD#L10-L20",
        "--word",
        "README.MD",
        "--cwd",
        "/tmp/project",
        "-W",
        "90%",
        "-H",
        "80%",
    ]) else {
        panic!("expected Command::TmuxOpen");
    };
    assert_eq!(opts.client.as_deref(), Some("/dev/ttys001"));
    assert_eq!(
        opts.hyperlink.as_deref(),
        Some("file:///tmp/README.MD#L10-L20")
    );
    assert_eq!(opts.word.as_deref(), Some("README.MD"));
    assert_eq!(opts.cwd, Some(PathBuf::from("/tmp/project")));
    assert_eq!(opts.width, "90%");
    assert_eq!(opts.height, "80%");

    let Ok(Command::TmuxOpen(pos)) = parse_args(&["tmux-open", "docs/PLAN.md"]) else {
        panic!("expected positional Command::TmuxOpen");
    };
    assert_eq!(pos.word.as_deref(), Some("docs/PLAN.md"));
    assert_eq!(pos.width, DEFAULT_MD_POPUP_WIDTH);
    assert_eq!(pos.height, DEFAULT_MD_POPUP_HEIGHT);

    // Empty hyperlink/word values from tmux format expansions are accepted as None.
    let Ok(Command::TmuxOpen(empty)) =
        parse_args(&["tmux-open", "--hyperlink", "", "--word", "   "])
    else {
        panic!("expected Command::TmuxOpen for empty values");
    };
    assert_eq!(empty.hyperlink, None);
    assert_eq!(empty.word, None);

    assert!(parse_args(&["tmux-open", "-W", "101%"]).is_err());
    assert!(parse_args(&["tmux-open", "--unknown"]).is_err());
}

#[test]
fn tmux_term_parses_options_and_validates() {
    assert!(matches!(
        parse_args(&["tmux-term", "--help"]),
        Ok(Command::TmuxTermHelp)
    ));
    assert!(tmux_term_help_text().contains("terraform apply"));
    assert!(help_text().contains("tmux-term"));

    let Ok(Command::TmuxTerm(defaults)) = parse_args(&["tmux-term"]) else {
        panic!("expected Command::TmuxTerm");
    };
    assert_eq!(defaults.pane_id, None);
    assert_eq!(defaults.cwd, None);
    assert_eq!(defaults.client, None);
    assert_eq!(defaults.width, DEFAULT_TERM_POPUP_WIDTH);
    assert_eq!(defaults.height, DEFAULT_TERM_POPUP_HEIGHT);
    assert_eq!(defaults.disarm_escape, None);

    let Ok(Command::TmuxTerm(opts)) = parse_args(&[
        "tmux-term",
        "-c",
        "/dev/ttys003",
        "-W",
        "90%",
        "-H",
        "75%",
        "--cwd",
        "/tmp/infra",
        "%42",
    ]) else {
        panic!("expected Command::TmuxTerm");
    };
    assert_eq!(opts.client.as_deref(), Some("/dev/ttys003"));
    assert_eq!(opts.width, "90%");
    assert_eq!(opts.height, "75%");
    assert_eq!(opts.cwd, Some(PathBuf::from("/tmp/infra")));
    assert_eq!(opts.pane_id.as_deref(), Some("%42"));
    assert_eq!(opts.disarm_escape, None);

    let Ok(Command::TmuxTerm(disarm_opts)) = parse_args(&[
        "tmux-term",
        "--disarm-escape",
        "am-term-s4-p31",
        "7",
        "--socket",
        "/tmp/tmux-501/default",
        "--delay-ms",
        "250",
    ]) else {
        panic!("expected Command::TmuxTerm with disarm_escape");
    };
    let disarm = disarm_opts.disarm_escape.expect("disarm_escape");
    assert_eq!(disarm.session_name, "am-term-s4-p31");
    assert_eq!(disarm.seq, "7");
    assert_eq!(disarm.socket_path.as_deref(), Some("/tmp/tmux-501/default"));
    assert_eq!(disarm.delay_ms, 250);

    assert!(parse_args(&["tmux-term", "-W", "0%"]).is_err());
    assert!(parse_args(&["tmux-term", "-H", "120%"]).is_err());
    assert!(parse_args(&["tmux-term", "%1", "%2"]).is_err());
    assert!(parse_args(&["tmux-term", "--disarm-escape", "am-term-s4-p31"]).is_err());
    assert!(parse_args(&["tmux-term", "--delay-ms", "99999"]).is_err());
    assert!(parse_args(&["tmux-term", "--unknown"]).is_err());
}
