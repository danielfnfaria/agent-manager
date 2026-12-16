use super::tmux::DEDICATED_STATUS_STYLE;
use super::toggle::{pane_exists_in_list, parse_toggle_pane_state};
use super::*;
use crate::cli::LaunchAgent;

fn base_opts(agent: LaunchAgent) -> LaunchOptions {
    LaunchOptions {
        agent,
        agent_args: Vec::new(),
        current_dir: PathBuf::from("/Users/dev/my-project"),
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
        log_lines: 5,
        tmux_status: true,
        memory: None,
        vault: None,
        dry_run: false,
    }
}

#[test]
fn uuid_v4_format_and_validation() {
    let id = format_uuid_v4([0xff; 16]);
    assert!(is_uuid(&id), "invalid uuid: {id}");
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));

    let generated = generate_uuid_v4().unwrap();
    assert!(is_uuid(&generated), "generated invalid uuid: {generated}");
    assert_eq!(&generated[14..15], "4");
    assert!(matches!(&generated[19..20], "8" | "9" | "a" | "b"));

    assert!(!is_uuid("not-a-uuid"));
    assert!(!is_uuid("12345678-1234-1234-1234-12345678901z"));
}

#[test]
fn claude_fresh_launch_injects_uuid_and_binds_explicit_session() {
    let uuid = "11111111-2222-4333-8444-555555555555".to_owned();
    let user_args = vec!["--model".to_owned(), "opus".to_owned()];
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &user_args,
        1_700_000_000_000,
        &["old-1".to_owned()],
        || uuid.clone(),
    );
    assert_eq!(
        plan.agent_args,
        vec!["--session-id", &uuid, "--model", "opus"]
    );
    assert_eq!(plan.binding, SessionBinding::ExplicitSession(uuid));
}

#[test]
fn claude_respects_explicit_session_id_resume_continue_and_fork() {
    let explicit = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_owned();

    // Explicit --session-id: no duplicate injection.
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &["--session-id".to_owned(), explicit.clone()],
        1000,
        &[],
        || panic!("should not generate uuid"),
    );
    assert_eq!(plan.agent_args, vec!["--session-id", &explicit]);
    assert_eq!(
        plan.binding,
        SessionBinding::ExplicitSession(explicit.clone())
    );

    // Explicit --resume <uuid>: binds directly.
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &["--resume".to_owned(), explicit.clone()],
        1000,
        &[],
        || panic!("should not generate uuid"),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::ExplicitSession(explicit.clone())
    );

    // Bare -r picker: waits for updated session >= T0 without excluding existing IDs.
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &["-r".to_owned()],
        1000,
        &["old-1".to_owned()],
        || panic!("should not generate uuid"),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 1000,
            exclude_sessions: Vec::new(),
        }
    );

    // -c / --continue without fork: latest in project.
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &["-c".to_owned()],
        1000,
        &["old-1".to_owned()],
        || panic!("should not generate uuid"),
    );
    assert_eq!(plan.binding, SessionBinding::LatestInProject);

    // --fork-session with -r: creates a new session, excludes existing IDs.
    let plan = plan_correlation(
        LaunchAgent::Claude,
        &["-r".to_owned(), explicit, "--fork-session".to_owned()],
        2000,
        &["old-1".to_owned(), "old-2".to_owned()],
        || panic!("should not generate uuid"),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 2000,
            exclude_sessions: vec!["old-1".to_owned(), "old-2".to_owned()],
        }
    );
}

#[test]
fn agy_and_opencode_correlation_modes() {
    // Fresh agy -> wait-new with pre-launch snapshot.
    let plan = plan_correlation(
        LaunchAgent::Antigravity,
        &["--model".to_owned(), "gemini-4-neon-high".to_owned()],
        3000,
        &["conv-1".to_owned()],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 3000,
            exclude_sessions: vec!["conv-1".to_owned()],
        }
    );

    // agy bare -r / --resume picker -> wait-new without excluding existing IDs.
    let plan = plan_correlation(
        LaunchAgent::Antigravity,
        &["-r".to_owned()],
        3000,
        &["conv-1".to_owned()],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 3000,
            exclude_sessions: Vec::new(),
        }
    );

    let plan = plan_correlation(
        LaunchAgent::Antigravity,
        &[
            "--resume".to_owned(),
            "--model".to_owned(),
            "gemini".to_owned(),
        ],
        3000,
        &["conv-1".to_owned()],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 3000,
            exclude_sessions: Vec::new(),
        }
    );

    // agy --conversation <id> -> explicit session.
    let plan = plan_correlation(
        LaunchAgent::Antigravity,
        &["--conversation=conv-99".to_owned()],
        3000,
        &[],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::ExplicitSession("conv-99".to_owned())
    );

    // opencode -s <id> -> explicit; opencode -s <id> --fork -> wait-new.
    let plan = plan_correlation(
        LaunchAgent::OpenCode,
        &["-s".to_owned(), "ses_abc".to_owned()],
        4000,
        &["ses_abc".to_owned()],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::ExplicitSession("ses_abc".to_owned())
    );

    let plan = plan_correlation(
        LaunchAgent::OpenCode,
        &["-s".to_owned(), "ses_abc".to_owned(), "--fork".to_owned()],
        4000,
        &["ses_abc".to_owned()],
        || unreachable!(),
    );
    assert_eq!(
        plan.binding,
        SessionBinding::WaitNew {
            after_ms: 4000,
            exclude_sessions: vec!["ses_abc".to_owned()],
        }
    );

    // Cap excludes at MAX_EXCLUDE_SESSIONS.
    let many: Vec<String> = (0..120).map(|i| format!("s-{i}")).collect();
    let plan = plan_correlation(
        LaunchAgent::Antigravity,
        &[],
        5000,
        &many,
        || unreachable!(),
    );
    let SessionBinding::WaitNew {
        exclude_sessions, ..
    } = plan.binding
    else {
        panic!("expected wait-new");
    };
    assert_eq!(exclude_sessions.len(), MAX_EXCLUDE_SESSIONS);
}

#[test]
fn initial_height_clamping() {
    let mut opts = base_opts(LaunchAgent::Claude);
    // Normal tall terminal (50 rows): default logs height = 7 + (5 + 1) = 13.
    assert_eq!(compute_initial_height(&opts, 50), 13);
    // Fewer log lines (3 -> no ruler): 7 + 3 = 10; 1 -> floored to 10 (MIN_OUTLINE_HEIGHT).
    opts.log_lines = 3;
    assert_eq!(compute_initial_height(&opts, 50), 10);
    opts.log_lines = 1;
    assert_eq!(compute_initial_height(&opts, 50), 10);
    opts.log_lines = 5;
    // Medium terminal (30 rows): 45% of 30 = 13, max_by_agent = 17 -> 13.
    assert_eq!(compute_initial_height(&opts, 30), 13);
    // Compact 24-row terminal: 45% of 24 = 10, max_by_agent = 11 -> 10.
    assert_eq!(compute_initial_height(&opts, 24), 10);
    // Tiny 16-row terminal: clamped to floor 4.
    assert_eq!(compute_initial_height(&opts, 16), 4);
    // Boxes-only mode defaults to 10.
    opts.boxes_only = true;
    assert_eq!(compute_initial_height(&opts, 50), 10);
    // Explicit --height is respected within safe cap.
    opts.boxes_only = false;
    opts.height = Some(18);
    assert_eq!(compute_initial_height(&opts, 50), 18);
    assert_eq!(compute_initial_height(&opts, 30), 13);
}

#[test]
fn tmux_command_builders_use_env_exec_and_forward_env_safely() {
    let env = ForwardedEnv {
        path: Some("/opt/homebrew/bin:/usr/bin".to_owned()),
        colorterm: Some("truecolor".to_owned()),
        home: Some("/tmp/custom-home".to_owned()),
        xdg_data_home: Some("/tmp/xdg-data".to_owned()),
        xdg_config_home: Some("/tmp/xdg-cfg".to_owned()),
        ..ForwardedEnv::default()
    };
    let args = build_new_session_args(&NewSessionSpec {
        session_name: "am-claude-proj-1234",
        window_name: "claude",
        cwd: Path::new("/tmp/proj"),
        size: (140, 45),
        env: &env,
        env_sync: &AgentEnvSync::default(),
        extra_agent_env: &[],
        agent_bin: Path::new("/opt/bin/claude"),
        agent_args: &["--session-id".to_owned(), "uuid-1".to_owned()],
    });
    assert!(args.windows(2).any(|w| w == ["-x", "140"]));
    assert!(args.windows(2).any(|w| w == ["-y", "45"]));
    assert!(
        args.windows(2)
            .any(|w| w == ["-e", "PATH=/opt/homebrew/bin:/usr/bin"])
    );
    assert!(args.windows(2).any(|w| w == ["-e", "COLORTERM=truecolor"]));
    assert!(
        args.windows(2)
            .any(|w| w == ["-e", "HOME=/tmp/custom-home"])
    );
    assert!(
        args.windows(2)
            .any(|w| w == ["-e", "XDG_DATA_HOME=/tmp/xdg-data"])
    );
    assert!(
        args.windows(2)
            .any(|w| w == ["-e", "XDG_CONFIG_HOME=/tmp/xdg-cfg"])
    );
    // Never override TERM, TMUX, or TMUX_PANE.
    assert!(!args.iter().any(|a| a.starts_with("TERM=")));
    assert!(!args.iter().any(|a| a.starts_with("TMUX=")));
    assert!(!args.iter().any(|a| a.starts_with("TMUX_PANE=")));
    // Ends with `-- /usr/bin/env <bin> <args...>` (>= 2 args after `--`).
    let sep = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &args[sep + 1..],
        &["/usr/bin/env", "/opt/bin/claude", "--session-id", "uuid-1"]
    );

    // Even with zero agent args, `/usr/bin/env <bin>` has 2 args so tmux skips `sh -c`.
    let win = build_new_window_args(&NewWindowSpec {
        window_name: "agy",
        cwd: Path::new("/tmp/proj"),
        env: &env,
        env_sync: &AgentEnvSync::default(),
        extra_agent_env: &[],
        agent_bin: Path::new("/Users/me/.local/bin/agy"),
        agent_args: &[],
    });
    let sep = win.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &win[sep + 1..],
        &["/usr/bin/env", "/Users/me/.local/bin/agy"]
    );

    // Footer monitor args include --logs, --tmux-auto-resize, --tmux-agent-pane, --watch-pid.
    let mut opts = base_opts(LaunchAgent::Claude);
    let mon = build_monitor_args(
        &opts,
        &SessionBinding::ExplicitSession("uuid-1".to_owned()),
        Some(999),
        Some("%1"),
    );
    assert!(mon.contains(&"--logs".to_owned()));
    assert!(!mon.contains(&"--boxes-only".to_owned()));
    assert!(mon.contains(&"--wait".to_owned()));
    assert!(mon.contains(&"--follow".to_owned()));
    assert!(mon.contains(&"--tmux-auto-resize".to_owned()));
    assert!(mon.windows(2).any(|w| w == ["--tmux-agent-pane", "%1"]));
    assert!(mon.windows(2).any(|w| w == ["--watch-pid", "999"]));

    // `--no-follow` omits `--follow` from the footer monitor args.
    opts.no_follow = true;
    let mon_no_follow = build_monitor_args(
        &opts,
        &SessionBinding::ExplicitSession("uuid-1".to_owned()),
        None,
        None,
    );
    assert!(!mon_no_follow.contains(&"--follow".to_owned()));
    assert!(!mon_no_follow.contains(&"--tmux-agent-pane".to_owned()));
    opts.no_follow = false;

    // `--boxes-only` explicitly passes `--boxes-only` (never `--logs`) to override config.toml.
    opts.boxes_only = true;
    let mon_boxes = build_monitor_args(
        &opts,
        &SessionBinding::ExplicitSession("uuid-1".to_owned()),
        None,
        Some("%1"),
    );
    assert!(mon_boxes.contains(&"--boxes-only".to_owned()));
    assert!(!mon_boxes.contains(&"--logs".to_owned()));

    let split = build_split_footer_args(
        "%1",
        13,
        Path::new("/tmp/proj"),
        &env,
        Path::new("/usr/local/bin/agent-manager"),
        &mon,
    );
    assert!(split.contains(&"-d".to_owned()));
    assert!(split.contains(&"-v".to_owned()));
    assert!(split.windows(2).any(|w| w == ["-l", "13"]));
    assert!(split.windows(2).any(|w| w == ["-t", "%1"]));

    // Toggle keybinding uses resolved binary path (quoting paths with spaces safely).
    let bind = build_toggle_bind_args("a", Path::new("/usr/local/bin/agent-manager"));
    assert_eq!(
        bind,
        vec![
            "bind-key",
            "-T",
            "prefix",
            "a",
            "run-shell",
            "-b",
            "/usr/local/bin/agent-manager tmux-toggle \"#{pane_id}\"",
        ]
    );
    let bind_spaced = build_toggle_bind_args("M-m", Path::new("/opt/my tools/agent-manager"));
    assert_eq!(
        bind_spaced,
        vec![
            "bind-key",
            "-T",
            "prefix",
            "M-m",
            "run-shell",
            "-b",
            "\"/opt/my tools/agent-manager\" tmux-toggle \"#{pane_id}\"",
        ]
    );

    // Session-scoped status bar on/off uses `-t <session_id>` with no `-g` or `-s`.
    let show_status = build_set_status_args("$7", true);
    assert_eq!(show_status, vec!["set-option", "-t", "$7", "status", "on"]);
    assert!(!show_status.contains(&"-g".to_owned()));
    assert!(!show_status.contains(&"-s".to_owned()));

    let hide_status = build_hide_status_args("$7");
    assert_eq!(hide_status, vec!["set-option", "-t", "$7", "status", "off"]);
    assert!(!hide_status.contains(&"-g".to_owned()));
    assert!(!hide_status.contains(&"-s".to_owned()));
}

#[test]
fn status_bar_widget_merge_and_toggle_keybinding_are_idempotent_and_safe() {
    let widget = build_status_widget(Path::new("/usr/local/bin/agent-manager"));
    assert_eq!(
        widget,
        " #(/usr/local/bin/agent-manager tmux-status --pane \"#{pane_id}\" --project \"#{pane_current_path}\") "
    );
    let widget_spaced = build_status_widget(Path::new("/opt/my tools/agent-manager"));
    assert!(
        widget_spaced.contains("\"/opt/my tools/agent-manager\" tmux-status"),
        "{widget_spaced}"
    );

    let embedded = build_embedded_status_widget(Path::new("/usr/local/bin/agent-manager"));
    assert!(
        embedded.starts_with("#[fg=colour252,bg=colour235]"),
        "{embedded}"
    );
    assert!(embedded.ends_with("#[default]"), "{embedded}");
    assert!(embedded.contains(&widget), "{embedded}");

    // Empty status-right -> widget alone.
    assert_eq!(merge_status_right("", &embedded), Some(embedded.clone()));
    assert_eq!(merge_status_right("   ", &embedded), Some(embedded.clone()));
    // Existing status-right -> prepended cleanly before trailing powerline pills.
    assert_eq!(
        merge_status_right("%H:%M", &embedded).as_deref(),
        Some(format!("{embedded} %H:%M").as_str())
    );
    assert_eq!(
        merge_status_right(" %H:%M", &embedded).as_deref(),
        Some(format!("{embedded} %H:%M").as_str())
    );
    // Already contains `tmux-status` -> idempotent None.
    assert_eq!(
        merge_status_right(
            "%H:%M #(agent-manager tmux-status --pane \"#{pane_id}\")",
            &embedded
        ),
        None
    );

    // Prefix hint formatting.
    assert_eq!(format_tmux_prefix_hint("C-b"), "^b");
    assert_eq!(format_tmux_prefix_hint("C-a"), "^a");
    assert_eq!(format_tmux_prefix_hint(""), "^b");
    assert_eq!(format_tmux_prefix_hint("M-Space"), "M-Space");

    // Pane memory flag parsing.
    assert_eq!(parse_pane_memory_flag("on"), Some(true));
    assert_eq!(parse_pane_memory_flag("TRUE"), Some(true));
    assert_eq!(parse_pane_memory_flag("off"), Some(false));
    assert_eq!(parse_pane_memory_flag("0"), Some(false));
    assert_eq!(parse_pane_memory_flag(""), None);
    assert_eq!(parse_pane_memory_flag("maybe"), None);

    // Dedicated standalone status bar: clean left badge, agent flow + shortcut hints on right,
    // and every command strictly session-scoped (`-t $3`, never `-g` or `-s`).
    let mut opts = base_opts(LaunchAgent::Antigravity);
    opts.current_dir = PathBuf::from("/Users/dev/my-project");
    let left = build_dedicated_status_left(&opts);
    assert!(left.contains("◆ my-project"), "{left}");
    assert!(left.contains("colour75"), "{left}");
    assert!(left.contains("client_prefix"), "{left}");

    let hints = build_shortcut_hints(&opts, "^b");
    assert!(hints.contains("^b a"), "{hints}");
    assert!(hints.contains("split"), "{hints}");
    assert!(hints.contains("^b A"), "{hints}");
    assert!(hints.contains("popup"), "{hints}");
    assert!(hints.contains("^b t"), "{hints}");
    assert!(hints.contains("term"), "{hints}");
    assert!(hints.contains("^b b"), "{hints}");
    assert!(hints.contains("bar"), "{hints}");

    let mut no_hints_opts = opts.clone();
    no_hints_opts.no_toggle_key = true;
    no_hints_opts.no_popup_key = true;
    no_hints_opts.no_term_key = true;
    no_hints_opts.no_status_key = true;
    assert!(build_shortcut_hints(&no_hints_opts, "^b").is_empty());

    let cmds = build_dedicated_status_bar_commands(
        "$3",
        Path::new("/usr/local/bin/agent-manager"),
        &opts,
        "^b",
    );
    assert_eq!(cmds.len(), 10);
    for cmd in &cmds {
        assert_eq!(cmd[0], "set-option");
        assert_eq!(cmd[1], "-t");
        assert_eq!(cmd[2], "$3");
        assert!(!cmd.contains(&"-g".to_owned()), "{cmd:?}");
        assert!(!cmd.contains(&"-s".to_owned()), "{cmd:?}");
    }
    assert!(cmds.iter().any(|c| c[3] == "status" && c[4] == "on"));
    assert!(
        cmds.iter()
            .any(|c| c[3] == "status-style" && c[4] == DEDICATED_STATUS_STYLE)
    );
    assert!(
        cmds.iter()
            .any(|c| c[3] == "status-left" && c[4].contains("◆ my-project"))
    );
    assert!(
        cmds.iter().any(|c| c[3] == "status-right"
            && c[4].contains("tmux-status")
            && c[4].contains("^b A"))
    );
    assert!(cmds.iter().any(|c| c[3] == "window-status-current-format"));
    assert!(cmds.iter().any(|c| c[3] == "window-status-format"));

    // Session-scoped status interval / right / right-length builders never pass `-g`.
    assert_eq!(
        build_status_interval_args("$3", 2),
        vec!["set-option", "-t", "$3", "status-interval", "2"]
    );
    assert_eq!(
        build_status_right_args("$3", &widget),
        vec!["set-option", "-t", "$3", "status-right", &widget]
    );
    assert_eq!(
        build_status_right_length_args("$3", 120),
        vec!["set-option", "-t", "$3", "status-right-length", "120"]
    );

    // Status bar toggle keybinding is session-scoped (no `-g`) and guards user bindings.
    let bind = build_status_bind_args("b");
    assert_eq!(
        bind,
        vec![
            "bind-key",
            "-T",
            "prefix",
            "b",
            "if-shell",
            "-F",
            "#{==:#{status},off}",
            "set-option status on",
            "set-option status off",
        ]
    );
    assert!(should_bind_default_status_key(false, ""));
    assert!(should_bind_default_status_key(
        true,
        "bind-key -T prefix b if-shell -F '#{==:#{status},off}' 'set-option status on' 'set-option status off'"
    ));
    assert!(!should_bind_default_status_key(
        true,
        "bind-key -T prefix b last-window"
    ));

    // Extended-keys (`modifyOtherKeys` / `csi-u`) shift aliases for single uppercase letters.
    assert_eq!(extended_shift_key_aliases("A"), vec!["S-a", "S-A"]);
    assert_eq!(extended_shift_key_aliases("P"), vec!["S-p", "S-P"]);
    assert!(extended_shift_key_aliases("a").is_empty());
    assert!(extended_shift_key_aliases("M-a").is_empty());
    assert!(extended_shift_key_aliases("S-a").is_empty());
}

#[test]
fn default_toggle_key_guard_never_clobbers_user_bindings() {
    // Exit code != 0 (unbound) -> bind.
    assert!(should_bind_default_key(false, ""));
    // Already bound to our own tmux-toggle -> safe to refresh binary path.
    assert!(should_bind_default_key(
        true,
        "bind-key -T prefix a run-shell -b '/usr/local/bin/agent-manager tmux-toggle \"#{pane_id}\"'"
    ));
    // Bound to an unrelated user command -> do NOT clobber.
    assert!(!should_bind_default_key(
        true,
        "bind-key -T prefix a send-prefix"
    ));
}

#[test]
fn popup_keybinding_and_guard_never_clobber_user_bindings() {
    let bind = build_popup_bind_args("A", Path::new("/usr/local/bin/agent-manager"));
    assert_eq!(
        bind,
        vec![
            "bind-key",
            "-T",
            "prefix",
            "A",
            "run-shell",
            "-b",
            "/usr/local/bin/agent-manager tmux-popup -c \"#{client_name}\" \"#{pane_id}\"",
        ]
    );
    let bind_spaced = build_popup_bind_args("p", Path::new("/opt/my tools/agent-manager"));
    assert_eq!(
        bind_spaced[6],
        "\"/opt/my tools/agent-manager\" tmux-popup -c \"#{client_name}\" \"#{pane_id}\""
    );

    assert!(should_bind_default_popup_key(false, ""));
    assert!(should_bind_default_popup_key(
        true,
        "bind-key -T prefix A run-shell -b '/usr/local/bin/agent-manager tmux-popup -c \"#{client_name}\" \"#{pane_id}\"'"
    ));
    assert!(!should_bind_default_popup_key(
        true,
        "bind-key -T prefix A command-prompt"
    ));
}

#[test]
fn adapt_monitor_args_for_popup_strips_split_flags_and_enforces_boxes_only() {
    let saved: Vec<String> = [
        "--source",
        "claude",
        "--project",
        "/tmp/proj",
        "--logs",
        "--log-lines",
        "5",
        "--session",
        "11111111-2222-4333-8444-555555555555",
        "--wait",
        "--follow",
        "--tmux-auto-resize",
        "--tmux-agent-pane",
        "%3",
        "--watch-pid",
        "999",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let adapted = adapt_monitor_args_for_popup(&saved);
    assert!(adapted.contains(&"--boxes-only".to_owned()));
    assert!(!adapted.contains(&"--logs".to_owned()));
    assert!(!adapted.contains(&"--log-lines".to_owned()));
    assert!(!adapted.contains(&"--tmux-auto-resize".to_owned()));
    assert!(!adapted.contains(&"--tmux-agent-pane".to_owned()));
    assert!(adapted.windows(2).any(|w| w == ["--source", "claude"]));
    assert!(
        adapted
            .windows(2)
            .any(|w| w == ["--session", "11111111-2222-4333-8444-555555555555"])
    );
    assert!(adapted.contains(&"--follow".to_owned()));

    let parsed = crate::cli::parse(adapted, PathBuf::from("/tmp")).expect("valid popup panel args");
    assert!(
        matches!(parsed, crate::cli::Command::Panel(_, o) if o.boxes_only && !o.logs && !o.tmux_auto_resize)
    );
}

#[test]
fn adhoc_popup_and_display_popup_args_are_valid() {
    let monitor_args = build_adhoc_popup_monitor_args(Path::new("/tmp/my repo"), Some(4242));
    let parsed = crate::cli::parse(monitor_args.clone(), PathBuf::from("/tmp"))
        .expect("valid adhoc popup args");
    assert!(matches!(
        parsed,
        crate::cli::Command::Panel(_, o) if o.boxes_only && !o.logs && o.wait && o.follow
    ));

    let env = ForwardedEnv {
        path: None,
        colorterm: Some("truecolor".to_owned()),
        home: None,
        xdg_data_home: None,
        xdg_config_home: None,
        ..ForwardedEnv::default()
    };
    let popup = build_display_popup_args(&DisplayPopupSpec {
        width: "85%",
        height: "55%",
        client: Some("/dev/ttys001"),
        cwd: Path::new("/tmp/my repo"),
        borderless: true,
        env: &env,
        monitor_bin: Path::new("/usr/local/bin/agent-manager"),
        monitor_args: &monitor_args,
    });
    assert_eq!(popup[0], "display-popup");
    assert!(popup.contains(&"-E".to_owned()));
    assert!(popup.contains(&"-B".to_owned()));
    assert!(popup.windows(2).any(|w| w == ["-c", "/dev/ttys001"]));
    assert!(popup.windows(2).any(|w| w == ["-w", "85%"]));
    assert!(popup.windows(2).any(|w| w == ["-h", "55%"]));
    assert!(popup.windows(2).any(|w| w == ["-d", "/tmp/my repo"]));
    assert!(popup.windows(2).any(|w| w == ["-e", "COLORTERM=truecolor"]));
}

#[test]
fn adhoc_monitor_args_are_valid_cli_panel_arguments() {
    let args = build_adhoc_monitor_args(Path::new("/tmp/my repo"), "%7", Some(4242));
    assert!(args.windows(2).any(|w| w == ["--source", "auto"]));
    assert!(args.windows(2).any(|w| w == ["--project", "/tmp/my repo"]));
    assert!(args.contains(&"--logs".to_owned()));
    assert!(args.windows(2).any(|w| w == ["--log-lines", "5"]));
    assert!(args.contains(&"--wait".to_owned()));
    assert!(args.contains(&"--follow".to_owned()));
    assert!(args.contains(&"--tmux-auto-resize".to_owned()));
    assert!(args.windows(2).any(|w| w == ["--tmux-agent-pane", "%7"]));
    assert!(args.windows(2).any(|w| w == ["--watch-pid", "4242"]));

    let parsed = crate::cli::parse(args, PathBuf::from("/tmp")).expect("valid panel args");
    assert!(matches!(parsed, crate::cli::Command::Panel(_, _)));
}

#[test]
fn toggle_pane_state_and_pane_list_parsing() {
    // Ordinary pane with all `@am_*` options unset.
    let ordinary = parse_toggle_pane_state("%3|@1|42|8888||||").unwrap();
    assert_eq!(ordinary.pane_id, "%3");
    assert_eq!(ordinary.window_id, "@1");
    assert_eq!(ordinary.pane_height, 42);
    assert_eq!(ordinary.pane_pid, Some(8888));
    assert_eq!(ordinary.agent_pane, None);
    assert_eq!(ordinary.footer_pane, None);
    assert_eq!(ordinary.stored_height, None);
    assert_eq!(ordinary.watch_pid, None);

    // Footer pane back-pointer (`@am_agent_pane != pane_id`).
    let footer = parse_toggle_pane_state("%4|@1|13|9999|%3|||").unwrap();
    assert_eq!(footer.pane_id, "%4");
    assert_eq!(footer.agent_pane.as_deref(), Some("%3"));
    assert_eq!(footer.footer_pane, None);

    // Launched agent pane with active footer and watch PID.
    let agent = parse_toggle_pane_state("%3|@1|28|8888|%3|%4|13|8888").unwrap();
    assert_eq!(agent.agent_pane.as_deref(), Some("%3"));
    assert_eq!(agent.footer_pane.as_deref(), Some("%4"));
    assert_eq!(agent.stored_height, Some(13));
    assert_eq!(agent.watch_pid, Some(8888));

    assert!(pane_exists_in_list("%1\n%3\n%4\n", "%4"));
    assert!(!pane_exists_in_list("%1\n%3\n", "%4"));

    let geom = parse_pane_target_geometry("%5 @2 36", 40).unwrap();
    assert_eq!(geom, ("%5".to_owned(), "@2".to_owned(), 36));
    let geom_fallback = parse_pane_target_geometry("%5 @2", 40).unwrap();
    assert_eq!(geom_fallback, ("%5".to_owned(), "@2".to_owned(), 40));
}

#[test]
fn sanitize_tmux_name_strips_special_chars() {
    assert_eq!(sanitize_tmux_name("agent-manager"), "agent-manager");
    assert_eq!(sanitize_tmux_name("my.proj:v2"), "my-proj-v2");
    assert_eq!(sanitize_tmux_name("///"), "session");
}

#[test]
fn memory_launch_injection_disabled_and_per_agent_behavior() {
    let base_args = vec![
        "--session-id".to_owned(),
        "11111111-2222-4333-8444-555555555555".to_owned(),
        "--model".to_owned(),
        "opus".to_owned(),
    ];
    let monitor_bin = Path::new("/usr/local/bin/agent-manager");
    let project_dir = Path::new("/tmp/sample-project");
    let vault_dir = Path::new("/tmp/custom-vault");

    // Disabled -> zero args, zero env, zero disk writes even for Antigravity without bundle root.
    for agent in [
        LaunchAgent::Claude,
        LaunchAgent::OpenCode,
        LaunchAgent::Antigravity,
        LaunchAgent::Codex,
    ] {
        let inj = apply_memory_launch_injection(&MemoryInjectionRequest {
            agent,
            base_agent_args: &base_args,
            memory_enabled: false,
            already_installed: false,
            monitor_bin,
            project_dir,
            vault_dir: Some(vault_dir),
            existing_opencode_env: None,
        });
        assert_eq!(inj.agent_args, base_args);
        assert!(inj.extra_agent_env.is_empty());
        assert_eq!(inj.mode, MemoryInjectionMode::Disabled);
    }

    // Globally installed -> never duplicates MCP config or routing prompt for any agent.
    for agent in [
        LaunchAgent::Claude,
        LaunchAgent::OpenCode,
        LaunchAgent::Antigravity,
        LaunchAgent::Codex,
    ] {
        let inj = apply_memory_launch_injection(&MemoryInjectionRequest {
            agent,
            base_agent_args: &base_args,
            memory_enabled: true,
            already_installed: true,
            monitor_bin,
            project_dir,
            vault_dir: Some(vault_dir),
            existing_opencode_env: None,
        });
        assert_eq!(inj.agent_args, base_args);
        assert!(inj.extra_agent_env.is_empty());
        assert_eq!(inj.mode, MemoryInjectionMode::InstalledGlobal);
    }

    // Claude enabled (not globally installed) -> prepends --mcp-config and --append-system-prompt while preserving --session-id & user args.
    let claude = apply_memory_launch_injection(&MemoryInjectionRequest {
        agent: LaunchAgent::Claude,
        base_agent_args: &base_args,
        memory_enabled: true,
        already_installed: false,
        monitor_bin,
        project_dir,
        vault_dir: Some(vault_dir),
        existing_opencode_env: None,
    });
    assert_eq!(claude.mode, MemoryInjectionMode::Ephemeral);
    assert_eq!(claude.agent_args[0], "--mcp-config");
    let mcp_json: serde_json::Value =
        serde_json::from_str(&claude.agent_args[1]).expect("valid claude mcp json");
    assert_eq!(
        mcp_json["mcpServers"]["agent-memory"]["command"],
        "/usr/local/bin/agent-manager"
    );
    assert_eq!(mcp_json["mcpServers"]["agent-memory"]["args"][0], "memory");
    assert_eq!(mcp_json["mcpServers"]["agent-memory"]["args"][1], "mcp");
    assert_eq!(claude.agent_args[2], "--append-system-prompt");
    assert!(claude.agent_args[3].contains("memory_brief"));
    assert_eq!(&claude.agent_args[4..], base_args.as_slice());
    assert!(claude.extra_agent_env.is_empty());

    // OpenCode enabled (not globally installed) -> merges OPENCODE_CONFIG_CONTENT into extra_agent_env without touching args.
    let opencode = apply_memory_launch_injection(&MemoryInjectionRequest {
        agent: LaunchAgent::OpenCode,
        base_agent_args: &base_args,
        memory_enabled: true,
        already_installed: false,
        monitor_bin,
        project_dir,
        vault_dir: Some(vault_dir),
        existing_opencode_env: Some(r#"{"theme":"dark","mcp":{"other":{"type":"local"}}}"#),
    });
    assert_eq!(opencode.mode, MemoryInjectionMode::Ephemeral);
    assert_eq!(opencode.agent_args, base_args);
    assert_eq!(opencode.extra_agent_env.len(), 1);
    assert_eq!(opencode.extra_agent_env[0].0, "OPENCODE_CONFIG_CONTENT");
    let oc_json: serde_json::Value =
        serde_json::from_str(&opencode.extra_agent_env[0].1).expect("valid opencode json");
    assert_eq!(oc_json["theme"], "dark");
    assert!(oc_json["mcp"]["other"].is_object());
    assert_eq!(oc_json["mcp"]["agent-memory"]["type"], "local");
    assert_eq!(oc_json["mcp"]["agent-memory"]["enabled"], true);

    // extra_agent_env is forwarded to tmux new-session and new-window, never split-window footer.
    let env = ForwardedEnv::default();
    let sess = build_new_session_args(&NewSessionSpec {
        session_name: "s1",
        window_name: "opencode",
        cwd: project_dir,
        size: (120, 40),
        env: &env,
        env_sync: &AgentEnvSync::default(),
        extra_agent_env: &opencode.extra_agent_env,
        agent_bin: Path::new("/usr/bin/opencode"),
        agent_args: &opencode.agent_args,
    });
    assert!(
        sess.iter()
            .any(|a| a.starts_with("OPENCODE_CONFIG_CONTENT="))
    );
    let win = build_new_window_args(&NewWindowSpec {
        window_name: "opencode",
        cwd: project_dir,
        env: &env,
        env_sync: &AgentEnvSync::default(),
        extra_agent_env: &opencode.extra_agent_env,
        agent_bin: Path::new("/usr/bin/opencode"),
        agent_args: &opencode.agent_args,
    });
    assert!(
        win.iter()
            .any(|a| a.starts_with("OPENCODE_CONFIG_CONTENT="))
    );

    // Antigravity not globally installed -> reports MissingGlobalInstall without writing any agy-bundle.
    let agy_missing = apply_memory_launch_injection(&MemoryInjectionRequest {
        agent: LaunchAgent::Antigravity,
        base_agent_args: &["--model".to_owned(), "gemini".to_owned()],
        memory_enabled: true,
        already_installed: false,
        monitor_bin,
        project_dir,
        vault_dir: Some(vault_dir),
        existing_opencode_env: None,
    });
    assert_eq!(agy_missing.mode, MemoryInjectionMode::MissingGlobalInstall);
    assert_eq!(agy_missing.agent_args, vec!["--model", "gemini"]);
    assert!(agy_missing.extra_agent_env.is_empty());

    // Codex not globally installed -> injects ephemeral `-c mcp_servers.agent-memory.*` overrides.
    let codex = apply_memory_launch_injection(&MemoryInjectionRequest {
        agent: LaunchAgent::Codex,
        base_agent_args: &["-m".to_owned(), "gpt-6.3-astra".to_owned()],
        memory_enabled: true,
        already_installed: false,
        monitor_bin,
        project_dir,
        vault_dir: Some(vault_dir),
        existing_opencode_env: None,
    });
    assert_eq!(codex.mode, MemoryInjectionMode::Ephemeral);
    assert!(codex.extra_agent_env.is_empty());
    assert_eq!(codex.agent_args[0], "-c");
    assert!(codex.agent_args[1].starts_with("mcp_servers.agent-memory.command="));
    assert_eq!(codex.agent_args[2], "-c");
    assert!(codex.agent_args[3].starts_with("mcp_servers.agent-memory.args="));
    assert!(codex.agent_args[3].contains("\"--agent\", \"codex\""));
    assert_eq!(&codex.agent_args[4..], &["-m", "gpt-6.3-astra"]);
}

#[test]
fn codex_correlation_modes_cover_fresh_resume_last_picker_and_fork() {
    let existing = vec!["old-1".to_owned(), "old-2".to_owned()];
    let uuid = "01a274d0-215b-7cf2-9953-ab5e51416082".to_owned();

    let fresh = plan_correlation(
        LaunchAgent::Codex,
        &["-m".to_owned(), "gpt-6.3-astra".to_owned()],
        5000,
        &existing,
        || panic!("no uuid gen for codex"),
    );
    assert_eq!(
        fresh.binding,
        SessionBinding::WaitNew {
            after_ms: 5000,
            exclude_sessions: existing.clone(),
        }
    );

    let resumed = plan_correlation(
        LaunchAgent::Codex,
        &["resume".to_owned(), uuid.clone()],
        5000,
        &existing,
        || panic!("no uuid gen for codex"),
    );
    assert_eq!(resumed.binding, SessionBinding::ExplicitSession(uuid));

    let last = plan_correlation(
        LaunchAgent::Codex,
        &[
            "-m".to_owned(),
            "gpt-6.3-astra".to_owned(),
            "resume".to_owned(),
            "--last".to_owned(),
        ],
        5000,
        &existing,
        || panic!("no uuid gen for codex"),
    );
    assert_eq!(last.binding, SessionBinding::LatestInProject);

    let picker = plan_correlation(
        LaunchAgent::Codex,
        &["resume".to_owned()],
        5000,
        &existing,
        || panic!("no uuid gen for codex"),
    );
    assert_eq!(
        picker.binding,
        SessionBinding::WaitNew {
            after_ms: 5000,
            exclude_sessions: Vec::new(),
        }
    );

    let forked = plan_correlation(
        LaunchAgent::Codex,
        &["fork".to_owned(), "--last".to_owned()],
        6000,
        &existing,
        || panic!("no uuid gen for codex"),
    );
    assert_eq!(
        forked.binding,
        SessionBinding::WaitNew {
            after_ms: 6000,
            exclude_sessions: existing,
        }
    );
}

#[test]
fn pin_monitor_argv_to_session_rewrites_wait_new_and_parses_cleanly() {
    let initial = vec![
        "--source".to_owned(),
        "antigravity".to_owned(),
        "--project".to_owned(),
        "/Users/dev/repo".to_owned(),
        "--logs".to_owned(),
        "--wait-new".to_owned(),
        "--after".to_owned(),
        "1700000000000".to_owned(),
        "--exclude-session".to_owned(),
        "old-1".to_owned(),
        "--exclude-session".to_owned(),
        "old-2".to_owned(),
        "--follow".to_owned(),
        "--tmux-agent-pane".to_owned(),
        "%12".to_owned(),
    ];
    let pinned = pin_monitor_argv_to_session(&initial, "new-conv-42");
    assert!(!pinned.iter().any(|a| a == "--wait-new"));
    assert!(!pinned.iter().any(|a| a == "--after"));
    assert!(!pinned.iter().any(|a| a == "--exclude-session"));
    assert!(pinned.windows(2).any(|w| w == ["--session", "new-conv-42"]));
    assert!(pinned.iter().any(|a| a == "--wait"));

    let parsed =
        crate::cli::parse(pinned.clone(), PathBuf::from("/tmp")).expect("valid pinned argv");
    assert!(
        matches!(parsed, crate::cli::Command::Panel(t, o) if t.request.session.as_deref() == Some("new-conv-42") && o.wait && !o.wait_new)
    );

    // Re-pinning after `/clear` replaces the old session ID cleanly.
    let repinned = pin_monitor_argv_to_session(&pinned, "newer-conv-99");
    assert_eq!(
        repinned
            .iter()
            .filter(|a| a.as_str() == "--session")
            .count(),
        1
    );
    assert!(
        repinned
            .windows(2)
            .any(|w| w == ["--session", "newer-conv-99"])
    );
}

#[test]
fn parse_sibling_pane_claims_tracks_other_panes_and_waiting_siblings() {
    let argv_pinned = serde_json::to_string(&[
        "--source",
        "claude",
        "--session",
        "uuid-from-argv",
        "--wait",
    ])
    .unwrap();
    let argv_waiting =
        serde_json::to_string(&["--source", "antigravity", "--wait-new", "--after", "100"])
            .unwrap();
    let raw = format!(
        "%1\t%1\tuuid-mine\t/work/repo\t{argv_pinned}\n\
         %2\t%1\t\t\t\n\
         %3\t%3\tuuid-sibling-1\t/work/repo\t{argv_waiting}\n\
         %4\t%4\t\t/work/repo\t{argv_pinned}\n\
         %5\t%5\t\t/work/repo\t{argv_waiting}\n\
         %6\t%6\t\t/work/other-repo\t{argv_waiting}\n"
    );

    let claims = parse_sibling_pane_claims(&raw, Some("%1"), Path::new("/work/repo"));
    assert!(!claims.claimed_sessions.contains("uuid-mine"));
    assert!(claims.claimed_sessions.contains("uuid-sibling-1"));
    assert!(claims.claimed_sessions.contains("uuid-from-argv"));
    assert!(claims.has_waiting_sibling_in_project);

    // Excluding `%5` leaves no waiting sibling in `/work/repo` (`%6` is in another repo).
    let claims_from_5 = parse_sibling_pane_claims(&raw, Some("%5"), Path::new("/work/repo"));
    assert!(claims_from_5.claimed_sessions.contains("uuid-mine"));
    assert!(claims_from_5.claimed_sessions.contains("uuid-sibling-1"));
    assert!(!claims_from_5.has_waiting_sibling_in_project);
}

#[test]
fn parse_and_resolve_tmux_environment_overlays_session_and_removals() {
    let global = parse_tmux_show_environment(
        "ACTIVE_PROFILE=issuerdirect\n\
         GIT_SSH_COMMAND=ssh -i /home/dev/.ssh/issuerdirect -o IdentitiesOnly=yes\n\
         KUBECONFIG=/home/dev/.kube/issuerdirect\n\
         HOME=/home/dev\n\
         -DISPLAY\n\
         INVALID-KEY=ignored\n",
    );
    assert_eq!(
        global.get("ACTIVE_PROFILE"),
        Some(&TmuxEnvEntry::Set("issuerdirect".to_owned()))
    );
    assert_eq!(
        global.get("GIT_SSH_COMMAND"),
        Some(&TmuxEnvEntry::Set(
            "ssh -i /home/dev/.ssh/issuerdirect -o IdentitiesOnly=yes".to_owned()
        ))
    );
    assert_eq!(global.get("DISPLAY"), Some(&TmuxEnvEntry::Removed));
    assert!(!global.contains_key("INVALID-KEY"));

    let session = parse_tmux_show_environment(
        "ACTIVE_PROFILE=pravaler\n\
         -KUBECONFIG\n\
         EXTRA_SESSION=1\n",
    );

    // Standalone (`session = None`): keeps global Set entries only.
    let standalone = resolve_effective_tmux_env(&global, None);
    assert_eq!(
        standalone.get("ACTIVE_PROFILE").map(String::as_str),
        Some("issuerdirect")
    );
    assert_eq!(
        standalone.get("KUBECONFIG").map(String::as_str),
        Some("/home/dev/.kube/issuerdirect")
    );
    assert!(!standalone.contains_key("DISPLAY"));

    // Inside tmux (`session = Some`): overlays Set and deletes Removed.
    let effective = resolve_effective_tmux_env(&global, Some(&session));
    assert_eq!(
        effective.get("ACTIVE_PROFILE").map(String::as_str),
        Some("pravaler")
    );
    assert!(!effective.contains_key("KUBECONFIG"));
    assert_eq!(
        effective.get("EXTRA_SESSION").map(String::as_str),
        Some("1")
    );
    assert_eq!(effective.get("HOME").map(String::as_str), Some("/home/dev"));
}

#[test]
fn agent_env_sync_preserves_caller_profile_and_unsets_stale_tmux_vars() {
    let mut caller = BTreeMap::new();
    caller.insert("HOME".to_owned(), "/home/dev".to_owned());
    caller.insert("PATH".to_owned(), "/custom/bin:/usr/bin".to_owned());
    caller.insert("ACTIVE_PROFILE".to_owned(), "personal".to_owned());
    caller.insert("GIT_AUTHOR_EMAIL".to_owned(), "me@personal.dev".to_owned());
    caller.insert("LESS".to_owned(), "-FRX".to_owned());
    // Tmux/shell-managed keys must never be synced or unset.
    caller.insert("TERM".to_owned(), "xterm-ghostty".to_owned());
    caller.insert("TERM_PROGRAM".to_owned(), "ghostty".to_owned());
    caller.insert("TMUX".to_owned(), "/tmp/tmux,1,0".to_owned());
    caller.insert("TMUX_PANE".to_owned(), "%5".to_owned());
    caller.insert("SHLVL".to_owned(), "3".to_owned());
    caller.insert("PWD".to_owned(), "/work/repo".to_owned());

    let mut tmux_env = BTreeMap::new();
    tmux_env.insert("HOME".to_owned(), "/home/dev".to_owned()); // unchanged
    tmux_env.insert("PATH".to_owned(), "/old/bin:/usr/bin".to_owned()); // changed
    tmux_env.insert("ACTIVE_PROFILE".to_owned(), "issuerdirect".to_owned()); // stale
    tmux_env.insert(
        "GIT_SSH_COMMAND".to_owned(),
        "ssh -i /home/dev/.ssh/issuerdirect".to_owned(),
    ); // absent from caller -> must unset
    tmux_env.insert(
        "KUBECONFIG".to_owned(),
        "/home/dev/.kube/issuerdirect".to_owned(),
    ); // absent from caller -> must unset
    tmux_env.insert("TERM".to_owned(), "tmux-256color".to_owned());
    tmux_env.insert("TERM_PROGRAM".to_owned(), "tmux".to_owned());
    tmux_env.insert("OPENCODE_CONFIG_CONTENT".to_owned(), "{}".to_owned());

    let extra = vec![(
        "OPENCODE_CONFIG_CONTENT".to_owned(),
        r#"{"mcp":{}}"#.to_owned(),
    )];

    // No running tmux server -> empty sync.
    assert!(AgentEnvSync::compute(&caller, None, &extra).is_empty());

    let sync = AgentEnvSync::compute(&caller, Some(&tmux_env), &extra);
    assert_eq!(
        sync.set_vars,
        vec![
            ("ACTIVE_PROFILE".to_owned(), "personal".to_owned()),
            ("GIT_AUTHOR_EMAIL".to_owned(), "me@personal.dev".to_owned()),
            ("LESS".to_owned(), "-FRX".to_owned()),
            ("PATH".to_owned(), "/custom/bin:/usr/bin".to_owned()),
        ]
    );
    assert_eq!(
        sync.unset_vars,
        vec!["GIT_SSH_COMMAND".to_owned(), "KUBECONFIG".to_owned()]
    );

    let forwarded = ForwardedEnv {
        path: Some("/custom/bin:/usr/bin".to_owned()),
        colorterm: Some("truecolor".to_owned()),
        home: Some("/home/dev".to_owned()),
        xdg_data_home: None,
        xdg_config_home: None,
        ..ForwardedEnv::default()
    };
    let sess_args = build_new_session_args(&NewSessionSpec {
        session_name: "am-agy-repo-1234",
        window_name: "agy",
        cwd: Path::new("/work/repo"),
        size: (120, 40),
        env: &forwarded,
        env_sync: &sync,
        extra_agent_env: &extra,
        agent_bin: Path::new("/opt/bin/agy"),
        agent_args: &["--model".to_owned(), "gemini".to_owned()],
    });
    // PATH is emitted once (from ForwardedEnv, not duplicated by AgentEnvSync).
    assert_eq!(
        sess_args.iter().filter(|a| a.starts_with("PATH=")).count(),
        1,
        "{sess_args:?}"
    );
    assert!(
        sess_args
            .windows(2)
            .any(|w| w == ["-e", "ACTIVE_PROFILE=personal"])
    );
    assert!(
        sess_args
            .windows(2)
            .any(|w| w == ["-e", "GIT_AUTHOR_EMAIL=me@personal.dev"])
    );
    assert!(sess_args.windows(2).any(|w| w == ["-e", "LESS=-FRX"]));
    assert!(!sess_args.iter().any(|a| a.starts_with("TERM=")));
    assert!(!sess_args.iter().any(|a| a.starts_with("TERM_PROGRAM=")));
    assert!(!sess_args.iter().any(|a| a.starts_with("TMUX=")));
    assert!(!sess_args.iter().any(|a| a.starts_with("TMUX_PANE=")));

    let sep = sess_args.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &sess_args[sep + 1..],
        &[
            "/usr/bin/env",
            "-u",
            "GIT_SSH_COMMAND",
            "-u",
            "KUBECONFIG",
            "/opt/bin/agy",
            "--model",
            "gemini",
        ]
    );

    // `new-window` applies the exact same `-e` and `/usr/bin/env -u` overrides.
    let win_args = build_new_window_args(&NewWindowSpec {
        window_name: "agy",
        cwd: Path::new("/work/repo"),
        env: &forwarded,
        env_sync: &sync,
        extra_agent_env: &extra,
        agent_bin: Path::new("/opt/bin/agy"),
        agent_args: &[],
    });
    assert!(
        win_args
            .windows(2)
            .any(|w| w == ["-e", "ACTIVE_PROFILE=personal"])
    );
    let win_sep = win_args.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &win_args[win_sep + 1..],
        &[
            "/usr/bin/env",
            "-u",
            "GIT_SSH_COMMAND",
            "-u",
            "KUBECONFIG",
            "/opt/bin/agy",
        ]
    );

    // Session-scoped `set-environment` uses `-t $9`, `--` (safe for `-FRX`), `-r` for removals, and never `-g`.
    let cmds = build_session_env_commands("$9", &sync);
    assert!(cmds.iter().all(|c| !c.contains(&"-g".to_owned())));
    assert!(cmds.contains(&vec![
        "set-environment".to_owned(),
        "-t".to_owned(),
        "$9".to_owned(),
        "--".to_owned(),
        "ACTIVE_PROFILE".to_owned(),
        "personal".to_owned(),
    ]));
    assert!(cmds.contains(&vec![
        "set-environment".to_owned(),
        "-t".to_owned(),
        "$9".to_owned(),
        "--".to_owned(),
        "LESS".to_owned(),
        "-FRX".to_owned(),
    ]));
    assert!(cmds.contains(&vec![
        "set-environment".to_owned(),
        "-t".to_owned(),
        "$9".to_owned(),
        "-r".to_owned(),
        "--".to_owned(),
        "GIT_SSH_COMMAND".to_owned(),
    ]));
    assert!(cmds.contains(&vec![
        "set-environment".to_owned(),
        "-t".to_owned(),
        "$9".to_owned(),
        "-r".to_owned(),
        "--".to_owned(),
        "KUBECONFIG".to_owned(),
    ]));
}

#[test]
fn agent_env_sync_respects_budget_and_redacts_secrets_in_dry_run_preview() {
    let sync = AgentEnvSync {
        set_vars: vec![
            ("ACTIVE_PROFILE".to_owned(), "personal".to_owned()),
            ("GIANT_BLOB".to_owned(), "x".repeat(20_000)),
            ("GH_TOKEN".to_owned(), "ghp_topsecret123".to_owned()),
            (
                "AWS_SECRET_ACCESS_KEY".to_owned(),
                "aws_secret_xyz".to_owned(),
            ),
        ],
        unset_vars: vec!["GIT_SSH_COMMAND".to_owned()],
    };
    let (sets, unsets) = sync.budgeted_pane_overrides(&ForwardedEnv::default(), 256);
    assert_eq!(unsets, vec!["GIT_SSH_COMMAND".to_owned()]);
    assert!(sets.iter().any(|(k, _)| *k == "ACTIVE_PROFILE"));
    assert!(sets.iter().any(|(k, _)| *k == "GH_TOKEN"));
    assert!(!sets.iter().any(|(k, _)| *k == "GIANT_BLOB"));

    let create = build_new_session_args(&NewSessionSpec {
        session_name: "s1",
        window_name: "claude",
        cwd: Path::new("/tmp/repo"),
        size: (120, 40),
        env: &ForwardedEnv::default(),
        env_sync: &sync,
        extra_agent_env: &[],
        agent_bin: Path::new("/usr/bin/claude"),
        agent_args: &[],
    });
    let preview = format_redacted_tmux_preview(Path::new("/usr/bin/tmux"), &create);
    assert!(preview.contains("ACTIVE_PROFILE=personal"), "{preview}");
    assert!(preview.contains("GH_TOKEN=<redacted>"), "{preview}");
    assert!(
        preview.contains("AWS_SECRET_ACCESS_KEY=<redacted>"),
        "{preview}"
    );
    assert!(!preview.contains("ghp_topsecret123"), "{preview}");
    assert!(!preview.contains("aws_secret_xyz"), "{preview}");
}

#[test]
fn forwarded_env_and_monitor_args_preserve_claude_config_dir_and_codex_home() {
    let env = ForwardedEnv {
        home: Some("/Users/dev".to_owned()),
        claude_config_dir: Some("/Users/dev/.claude-work".to_owned()),
        codex_home: Some("/Users/dev/.codex-work".to_owned()),
        ..ForwardedEnv::default()
    };
    assert!(env.emits_key("CLAUDE_CONFIG_DIR"));
    assert!(env.emits_key("CODEX_HOME"));

    let opts = base_opts(LaunchAgent::Claude);
    let binding = SessionBinding::ExplicitSession("11111111-2222-4333-8444-555555555555".into());
    let monitor_args = build_monitor_args_with_root(
        &opts,
        &binding,
        Some(4242),
        Some("%9"),
        Some(Path::new("/Users/dev/.claude-work")),
    );
    let root_idx = monitor_args
        .iter()
        .position(|a| a == "--root")
        .expect("expected --root in monitor_args");
    assert_eq!(monitor_args[root_idx + 1], "/Users/dev/.claude-work");

    let split = build_split_footer_args(
        "%9",
        12,
        Path::new("/Users/dev/my-project"),
        &env,
        Path::new("/usr/local/bin/agent-manager"),
        &monitor_args,
    );
    assert!(
        split.contains(&"CLAUDE_CONFIG_DIR=/Users/dev/.claude-work".to_owned()),
        "split={split:?}"
    );
    assert!(
        split.contains(&"CODEX_HOME=/Users/dev/.codex-work".to_owned()),
        "split={split:?}"
    );

    // Popup adaptation and session pinning must preserve `--root`.
    let popup_args = adapt_monitor_args_for_popup(&monitor_args);
    let popup_root = popup_args
        .iter()
        .position(|a| a == "--root")
        .expect("popup must preserve --root");
    assert_eq!(popup_args[popup_root + 1], "/Users/dev/.claude-work");

    let pinned_args = pin_monitor_argv_to_session(&monitor_args, "new-session-id");
    let pinned_root = pinned_args
        .iter()
        .position(|a| a == "--root")
        .expect("pin_monitor_argv_to_session must preserve --root");
    assert_eq!(pinned_args[pinned_root + 1], "/Users/dev/.claude-work");
}

#[test]
fn markdown_target_resolution_covers_hyperlinks_paths_and_ignores_non_md() {
    let cwd = Path::new("/Users/dev/project");
    let home = Some(Path::new("/Users/dev"));

    // OSC 8 file:// hyperlink with line anchor, spaces (%20), and uppercase .MD extension.
    assert_eq!(
        resolve_markdown_target(
            Some("file:///Users/dev/My%20Docs/GUIDE.MD#L10-L20"),
            Some("GUIDE.MD"),
            cwd,
            home,
        ),
        Some(MarkdownTarget::LocalFile(PathBuf::from(
            "/Users/dev/My Docs/GUIDE.MD"
        )))
    );

    // file://localhost/ form.
    assert_eq!(
        resolve_markdown_target(
            Some("file://localhost/tmp/notes.markdown?raw=1"),
            None,
            cwd,
            home,
        ),
        Some(MarkdownTarget::LocalFile(PathBuf::from(
            "/tmp/notes.markdown"
        )))
    );

    // Plain-text relative path with punctuation and :line:col suffix.
    assert_eq!(
        resolve_markdown_target(None, Some("(`docs/ARCHITECTURE.md:42:10`),"), cwd, home),
        Some(MarkdownTarget::LocalFile(PathBuf::from(
            "/Users/dev/project/docs/ARCHITECTURE.md"
        )))
    );

    // Inline Markdown link syntax in plain text.
    assert_eq!(
        resolve_markdown_target(None, Some("[README](README.md#install)"), cwd, home),
        Some(MarkdownTarget::LocalFile(PathBuf::from(
            "/Users/dev/project/README.md"
        )))
    );

    // Tilde expansion.
    assert_eq!(
        resolve_markdown_target(None, Some("~/notes/todo.MD"), cwd, home),
        Some(MarkdownTarget::LocalFile(PathBuf::from(
            "/Users/dev/notes/todo.MD"
        )))
    );

    // Remote HTTPS Markdown URL (strips fragment, keeps query).
    let remote = resolve_markdown_target(
        Some("https://raw.githubusercontent.com/org/repo/main/README.MD?token=abc#top"),
        None,
        cwd,
        home,
    )
    .expect("expected remote markdown target");
    assert_eq!(
        remote,
        MarkdownTarget::RemoteUrl(
            "https://raw.githubusercontent.com/org/repo/main/README.MD?token=abc".to_owned()
        )
    );
    assert_eq!(remote.popup_title(), "README.MD");

    // Non-Markdown targets are ignored silently, including when hyperlink overrides word.
    assert_eq!(
        resolve_markdown_target(
            Some("https://example.com/docs/intro"),
            Some("README.md"),
            cwd,
            home,
        ),
        None
    );
    assert_eq!(
        resolve_markdown_target(None, Some("crates/cli/src/main.rs:12"), cwd, home),
        None
    );
    assert_eq!(resolve_markdown_target(None, Some(".md"), cwd, home), None);
    assert_eq!(
        resolve_markdown_target(Some(""), Some("  "), cwd, home),
        None
    );
}

#[test]
fn md_popup_and_missing_glow_builders() {
    let args = build_md_popup_args(&MdPopupSpec {
        width: "85%",
        height: "85%",
        client: Some("/dev/ttys002"),
        title: "README.MD",
        cwd: Path::new("/tmp/repo"),
        glow_bin: Path::new("/opt/homebrew/bin/glow"),
        target_arg: "/tmp/repo/README.MD",
    });
    assert_eq!(
        args,
        vec![
            "display-popup",
            "-E",
            "-c",
            "/dev/ttys002",
            "-w",
            "85%",
            "-h",
            "85%",
            "-T",
            " README.MD ",
            "-d",
            "/tmp/repo",
            "--",
            "/opt/homebrew/bin/glow",
            "-p",
            "/tmp/repo/README.MD",
        ]
    );

    let msg = build_missing_glow_message_args(Some("/dev/ttys002"));
    assert_eq!(msg[0], "display-message");
    assert_eq!(msg[1], "-c");
    assert_eq!(msg[2], "/dev/ttys002");
    assert!(msg[3].contains("glow not found"), "{msg:?}");
}

#[test]
fn tmux_conf_template_renders_placeholders_escaping_and_conditionals() {
    let ctx = TmuxTemplateContext {
        session_id: "$7".to_owned(),
        monitor_bin: "/usr/local/bin/agent-manager".to_owned(),
        status: "on".to_owned(),
        status_interval: 2,
        status_style: "bg=colour235,fg=colour252".to_owned(),
        status_left_length: 48,
        status_left: "◆ $project \"quoted\"".to_owned(),
        status_right_length: 160,
        status_right: " #(agent-manager tmux-status --pane \"#{pane_id}\") ".to_owned(),
        embedded_status_right: String::new(),
        window_status_current_format: "#[bold]#I:#W".to_owned(),
        window_status_format: "#I:#W".to_owned(),
        set_titles_string: "pravaler:#{?#{!=:#{@am_session_title},},#{@am_session_title},my-repo}"
            .to_owned(),
        md_popup_width: "85%".to_owned(),
        md_popup_height: "85%".to_owned(),
        term_key: "t".to_owned(),
        term_popup_width: "85%".to_owned(),
        term_popup_height: "80%".to_owned(),
        enable_hyperlinks: true,
        bind_md_mouse: true,
        bind_md_copy: false,
        bind_term_key: true,
        bind_popup_escape: true,
        standalone: true,
        embedded_status: false,
        embedded_status_right_changed: false,
        embedded_status_right_length_changed: false,
    };

    let rendered = render_tmux_conf_template(DEFAULT_TMUX_CONF_TEMPLATE, &ctx);
    assert!(
        rendered.contains("set-option -as terminal-features ',*:hyperlinks'"),
        "{rendered}"
    );
    assert!(
        rendered.contains("set-option -t '$7' set-titles on"),
        "{rendered}"
    );
    assert!(
        rendered.contains(
            "set-option -t '$7' set-titles-string \"pravaler:#{?#{!=:#{@am_session_title},},#{@am_session_title},my-repo}\""
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("set-option -t '$7' mouse on"),
        "{rendered}"
    );
    assert!(
        rendered.contains(
            "bind-key -n C-MouseDown1Pane run-shell -b '/usr/local/bin/agent-manager tmux-open"
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains(
            "bind-key -T prefix t run-shell -b '/usr/local/bin/agent-manager tmux-term -c \"#{client_name}\" -W \"85%\" -H \"80%\" \"#{pane_id}\"'"
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("bind-key -n Escape if-shell -F '#{m:am-term-*,#{session_name}}' {")
            && rendered.contains("if-shell -F '#{!=:#{@am_term_esc_armed},}' {")
            && rendered.contains("set-option -u @am_term_esc_armed")
            && rendered.contains("detach-client")
            && rendered.contains("set-option -F @am_term_esc_seq '#{e|+:#{@am_term_esc_seq},1}'")
            && rendered.contains(
                "run-shell -b '/usr/local/bin/agent-manager tmux-term --disarm-escape \"#{session_name}\" \"#{@am_term_esc_seq}\" --socket \"#{socket_path}\"'"
            )
            && rendered.contains(
                "if-shell -F '#{m:am-md-*,#{session_name}}' 'kill-session' 'send-keys Escape'"
            ),
        "{rendered}"
    );
    assert!(
        !rendered.contains("bind-key -T copy-mode-vi o"),
        "bind_md_copy=false should omit copy-mode binding:\n{rendered}"
    );
    // Double-quoted values escape `$` and `"` so tmux source-file preserves literals.
    assert!(
        rendered.contains(r#"set-option -t '$7' status-left "◆ \$project \"quoted\"""#),
        "{rendered}"
    );
    assert!(
        rendered.contains(
            r##"set-option -t '$7' status-right " #(agent-manager tmux-status --pane \"#{pane_id}\") ""##
        ),
        "{rendered}"
    );
    assert!(
        !rendered.contains("{{") && !rendered.contains("# @if") && !rendered.contains("# @endif"),
        "no unexpanded placeholders or directives should remain:\n{rendered}"
    );

    // Embedded mode omits standalone options and conditionally emits merged status-right.
    let mut embedded_ctx = ctx.clone();
    embedded_ctx.standalone = false;
    embedded_ctx.embedded_status = true;
    embedded_ctx.embedded_status_right = "WIDGET | existing".to_owned();
    embedded_ctx.embedded_status_right_changed = true;
    embedded_ctx.embedded_status_right_length_changed = false;
    embedded_ctx.enable_hyperlinks = false;
    let embedded = render_tmux_conf_template(DEFAULT_TMUX_CONF_TEMPLATE, &embedded_ctx);
    assert!(!embedded.contains("terminal-features"), "{embedded}");
    assert!(!embedded.contains("status-style"), "{embedded}");
    assert!(
        embedded.contains("set-option -t '$7' status-right \"WIDGET | existing\""),
        "{embedded}"
    );
    assert!(!embedded.contains("status-right-length"), "{embedded}");

    // Guards for hyperlinks and default markdown keybindings.
    assert!(should_enable_hyperlinks(""));
    assert!(should_enable_hyperlinks("terminal-features[0] xterm*:RGB"));
    assert!(!should_enable_hyperlinks(
        "terminal-features[1] ,*:hyperlinks"
    ));
    assert!(should_bind_default_md_key(false, ""));
    assert!(should_bind_default_md_key(
        true,
        "bind-key -T root C-MouseDown1Pane run-shell -b 'agent-manager tmux-open'"
    ));
    assert!(!should_bind_default_md_key(
        true,
        "bind-key -T root C-MouseDown1Pane display-popup"
    ));
    assert_eq!(
        escape_tmux_double_quoted("~/$a\\b\"c"),
        "\\~/\\$a\\\\b\\\"c"
    );
    assert_eq!(escape_tmux_single_quoted_token("a'b"), "a'\"'\"'b");
}

#[test]
fn tmux_conf_loader_prefers_user_override_when_present() {
    let dir = std::env::temp_dir().join(format!(
        "agent-manager-tmux-tmpl-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg_dir = dir.join("agent-manager");
    std::fs::create_dir_all(&cfg_dir).unwrap();

    // Without override file -> built-in template.
    let (src, content) = load_tmux_conf_template(Some(dir.to_str().unwrap()), None);
    assert_eq!(src, TmuxConfigSource::BuiltIn);
    assert_eq!(content, DEFAULT_TMUX_CONF_TEMPLATE);

    // With override file -> user override template.
    let override_path = cfg_dir.join("tmux.conf");
    std::fs::write(&override_path, "set-option -t '{{session_id}}' mouse on\n").unwrap();
    let (src, content) = load_tmux_conf_template(Some(dir.to_str().unwrap()), None);
    assert_eq!(src, TmuxConfigSource::UserOverride(override_path.clone()));
    assert_eq!(content, "set-option -t '{{session_id}}' mouse on\n");

    // Path resolution falls back to HOME/.config when XDG_CONFIG_HOME is unset.
    assert_eq!(
        resolve_user_tmux_conf_path(None, Some("/home/alice")),
        Some(PathBuf::from("/home/alice/.config/agent-manager/tmux.conf"))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn term_keybinding_and_guard_allow_clock_mode_without_clobbering_user_bindings() {
    let mut opts = base_opts(LaunchAgent::Claude);
    assert_eq!(effective_term_key(&opts), DEFAULT_TERM_KEY);
    opts.term_key = Some("T".to_owned());
    assert_eq!(effective_term_key(&opts), "T");

    let bind = build_term_bind_args("t", Path::new("/usr/local/bin/agent-manager"));
    assert_eq!(
        bind,
        vec![
            "bind-key",
            "-T",
            "prefix",
            "t",
            "run-shell",
            "-b",
            "/usr/local/bin/agent-manager tmux-term -c \"#{client_name}\" -W \"85%\" -H \"80%\" \"#{pane_id}\"",
        ]
    );

    // Guard allows unbound, stock tmux `clock-mode`, our `tmux-term`, and upgrades
    // from the previous `display-popup` binding while preserving custom user bindings.
    assert!(should_bind_default_term_key(false, ""));
    assert!(should_bind_default_term_key(
        true,
        "bind-key    -T prefix       t                      clock-mode"
    ));
    assert!(should_bind_default_term_key(
        true,
        "bind-key -T prefix t run-shell -b 'agent-manager tmux-term -c \"#{client_name}\" \"#{pane_id}\"'"
    ));
    assert!(should_bind_default_term_key(
        true,
        "bind-key -T prefix t display-popup -E -d \"#{pane_current_path}\""
    ));
    assert!(!should_bind_default_term_key(
        true,
        "bind-key -T prefix t new-window"
    ));
}

#[test]
fn tmux_term_scratch_session_env_merge_and_builders() {
    assert!(is_term_scratch_session("am-term-s49-p107"));
    assert!(!is_term_scratch_session("am-agy-agent-manager-4eb13682"));
    assert_eq!(term_scratch_session_name("$49", "%107"), "am-term-s49-p107");
    assert_eq!(
        parse_tmux_socket_path(Some("/private/tmp/tmux-501/default,61509,49")),
        Some("/private/tmp/tmux-501/default".to_owned())
    );
    assert_eq!(parse_tmux_socket_path(None), None);

    assert_eq!(
        format_term_popup_title(Path::new("/work/infra"), Some("pravaler")),
        " infra (pravaler) · Esc Esc hide "
    );
    assert_eq!(
        format_term_popup_title(Path::new("/work/agent-manager"), None),
        " agent-manager · Esc Esc hide "
    );

    assert_eq!(
        build_term_esc_query_args("am-term-s49-p107", Some("/tmp/tmux-501/default")),
        vec![
            "-S",
            "/tmp/tmux-501/default",
            "show-option",
            "-t",
            "=am-term-s49-p107:",
            "-qv",
            OPT_TERM_ESC_ARMED,
        ]
    );
    assert_eq!(
        build_term_esc_clear_args("am-term-s49-p107", None),
        vec![
            "set-option",
            "-t",
            "=am-term-s49-p107:",
            "-u",
            OPT_TERM_ESC_ARMED,
        ]
    );

    // Esc popup close binding & guard never clobber custom user Escape bindings.
    let esc_bind = build_popup_escape_bind_args(Path::new("/usr/local/bin/agent-manager"));
    assert_eq!(esc_bind[0], "bind-key");
    assert_eq!(esc_bind[1], "-n");
    assert_eq!(esc_bind[2], "Escape");
    assert!(esc_bind[5].contains("am-term-*"));
    assert!(
        esc_bind[6].contains("@am_term_esc_armed")
            && esc_bind[6].contains("detach-client")
            && esc_bind[6].contains("send-keys Escape")
            && esc_bind[6].contains("#{e|+:#{@am_term_esc_seq},1}")
            && esc_bind[6].contains("/usr/local/bin/agent-manager tmux-term --disarm-escape"),
        "{}",
        esc_bind[6]
    );
    assert!(esc_bind[7].contains("am-md-*") && esc_bind[7].contains("kill-session"));
    assert!(should_bind_default_popup_escape(false, ""));
    assert!(should_bind_default_popup_escape(
        true,
        "bind-key -T root Escape if-shell -F '#{m:am-term-*,#{session_name}}' detach-client ..."
    ));
    assert!(!should_bind_default_popup_escape(
        true,
        "bind-key -T root Escape copy-mode"
    ));

    // Transient Markdown session helper for Esc-closable glow popups.
    assert_eq!(md_popup_session_name(4242), "am-md-4242");
    let md_create = build_md_session_create_args(
        "am-md-4242",
        Path::new("/work/repo"),
        Path::new("/opt/homebrew/bin/glow"),
        "/work/repo/README.md",
    );
    assert!(
        md_create.windows(2).any(|w| w == ["-s", "am-md-4242"]),
        "{md_create:?}"
    );
    assert!(
        md_create
            .windows(3)
            .any(|w| w == ["/opt/homebrew/bin/glow", "-p", "/work/repo/README.md"]),
        "{md_create:?}"
    );

    // Merge host session delta + pane overlay (`in-place` / `-w` launch profile).
    let global = parse_tmux_show_environment(
        "ACTIVE_PROFILE=issuerdirect\nKUBECONFIG=/kube/issuerdirect\nSTALE=1\n",
    );
    let host_session = parse_tmux_show_environment("SESSION_VAR=keep\n-STALE\n");
    let pane_overlay = AgentEnvSync {
        set_vars: vec![
            ("ACTIVE_PROFILE".to_owned(), "pravaler".to_owned()),
            ("KUBECONFIG".to_owned(), "/kube/pravaler".to_owned()),
        ],
        unset_vars: vec!["SESSION_VAR".to_owned()],
    };
    let merged = AgentEnvSync::merge_session_and_pane(&host_session, Some(&pane_overlay));
    assert_eq!(
        merged.set_vars,
        vec![
            ("ACTIVE_PROFILE".to_owned(), "pravaler".to_owned()),
            ("KUBECONFIG".to_owned(), "/kube/pravaler".to_owned()),
        ]
    );
    assert_eq!(
        merged.unset_vars,
        vec!["SESSION_VAR".to_owned(), "STALE".to_owned()]
    );
    assert_eq!(
        AgentEnvSync::resolve_effective_var(
            "ACTIVE_PROFILE",
            &global,
            &host_session,
            Some(&pane_overlay)
        ),
        Some("pravaler".to_owned())
    );

    // Host session removing ACTIVE_PROFILE overrides global.
    let stripped_session = parse_tmux_show_environment("-ACTIVE_PROFILE\n");
    assert_eq!(
        AgentEnvSync::resolve_effective_var("ACTIVE_PROFILE", &global, &stripped_session, None),
        None
    );

    let create = build_term_scratch_create_args(&TermScratchCreateSpec {
        scratch_name: "am-term-s9-p30",
        cwd: Path::new("/work/infra"),
        shell_bin: Path::new("/bin/zsh"),
        env_sync: &merged,
    });
    assert!(
        create.windows(2).any(|w| w == ["-s", "am-term-s9-p30"]),
        "{create:?}"
    );
    assert!(
        create
            .windows(2)
            .any(|w| w == ["-e", "ACTIVE_PROFILE=pravaler"]),
        "{create:?}"
    );
    assert!(
        create
            .windows(2)
            .any(|w| w == ["-e", "KUBECONFIG=/kube/pravaler"]),
        "{create:?}"
    );
    assert!(
        create
            .windows(5)
            .any(|w| w == ["/usr/bin/env", "-u", "SESSION_VAR", "-u", "STALE"]),
        "{create:?}"
    );
    assert_eq!(create.last().map(String::as_str), Some("/bin/zsh"));

    let opts_cmds = build_term_scratch_option_commands("$55");
    assert_eq!(opts_cmds.len(), 4);
    assert!(opts_cmds.contains(&vec![
        "set-option".to_owned(),
        "-t".to_owned(),
        "$55".to_owned(),
        "detach-on-destroy".to_owned(),
        "on".to_owned(),
    ]));
    assert!(opts_cmds.contains(&vec![
        "set-option".to_owned(),
        "-t".to_owned(),
        "$55".to_owned(),
        "status".to_owned(),
        "off".to_owned(),
    ]));

    let attach = build_term_popup_attach_args(&TermPopupAttachSpec {
        width: "85%",
        height: "80%",
        client: Some("/dev/ttys005"),
        title: " infra (pravaler) · ^b d hide ",
        cwd: Path::new("/work/infra"),
        tmux_bin: Path::new("/opt/homebrew/bin/tmux"),
        socket_path: Some("/private/tmp/tmux-501/default"),
        scratch_name: "am-term-s9-p30",
    });
    assert_eq!(
        attach,
        vec![
            "display-popup",
            "-E",
            "-c",
            "/dev/ttys005",
            "-w",
            "85%",
            "-h",
            "80%",
            "-T",
            " infra (pravaler) · ^b d hide ",
            "-d",
            "/work/infra",
            "--",
            "/usr/bin/env",
            "-u",
            "TMUX",
            "/opt/homebrew/bin/tmux",
            "-S",
            "/private/tmp/tmux-501/default",
            "attach-session",
            "-t",
            "=am-term-s9-p30",
        ]
    );

    assert_eq!(
        build_detach_client_args(Some("/dev/ttys009"), "$55"),
        vec!["detach-client", "-t", "/dev/ttys009"]
    );
    assert_eq!(
        build_detach_client_args(None, "$55"),
        vec!["detach-client", "-s", "$55"]
    );

    let parsed =
        parse_term_pane_context("$49|am-agy-agent-manager|%107|/work/repo|%107|36204|/work/repo")
            .expect("expected parsed context");
    assert_eq!(parsed.session_id, "$49");
    assert_eq!(parsed.pane_id, "%107");
    assert_eq!(parsed.watch_pid, Some(36204));
    assert_eq!(parsed.stored_cwd, Some(PathBuf::from("/work/repo")));
}

#[test]
fn terminal_title_string_formats_profile_prefix_and_sanitizes_titles() {
    assert_eq!(
        build_terminal_title_string(Some("pravaler"), "cubestack-financeiro"),
        "pravaler:#{?#{!=:#{@am_session_title},},#{@am_session_title},cubestack-financeiro}"
    );
    assert_eq!(
        build_terminal_title_string(None, "agent-manager"),
        "#{?#{!=:#{@am_session_title},},#{@am_session_title},agent-manager}"
    );
    // `#` in profile or project name is escaped so tmux format parsing stays safe.
    assert_eq!(
        build_terminal_title_string(Some("team#1"), "repo#2"),
        "team##1:#{?#{!=:#{@am_session_title},},#{@am_session_title},repo##2}"
    );

    assert_eq!(
        sanitize_terminal_title("  Fix\n\tGhostty   Title  ", 60),
        Some("Fix Ghostty Title".to_owned())
    );
    assert_eq!(sanitize_terminal_title("   \n\t ", 60), None);
    let truncated =
        sanitize_terminal_title("A very long session title that exceeds twenty chars", 20)
            .expect("expected truncated title");
    assert!(truncated.ends_with('…'), "{truncated}");
    assert!(truncated.chars().count() <= 20, "{truncated}");

    let mut opts = base_opts(LaunchAgent::Antigravity);
    assert_eq!(launch_fallback_title(&opts), "my-project");
    opts.session_name = Some("custom-name".to_owned());
    assert_eq!(launch_fallback_title(&opts), "custom-name");
}
