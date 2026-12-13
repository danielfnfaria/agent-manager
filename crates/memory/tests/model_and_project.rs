//! Unit and integration tests for `model` and `project` modules.

use memory::{
    EXCERPT_L0_MAX_CHARS, EXCERPT_L1_MAX_CHARS, Handoff, HandoffStatus, Kind, PROJECT_SCOPE_BOOST,
    Page, PageMeta, PathHint, Scope, agy_bundle_dir_from_env, excerpt_l0, excerpt_l1,
    extract_links, is_expired, normalize_git_remote_url, normalize_slug, parse_handoff_markdown,
    parse_markdown, render_handoff_markdown, render_markdown, resolve_project_id, rrf_fuse,
    vault_dir_from_env,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn scope_and_kind_validation() {
    for k in [Kind::Rule, Kind::Decision, Kind::Gotcha, Kind::Note] {
        assert!(k.validate_for_scope(Scope::Project).is_ok());
    }
    for k in [Kind::Pattern, Kind::Tool] {
        let err = k.validate_for_scope(Scope::Project).unwrap_err();
        assert!(err.contains("rule, decision, gotcha, note"), "err={err}");
    }

    for k in [Kind::Rule, Kind::Pattern, Kind::Tool] {
        assert!(k.validate_for_scope(Scope::Global).is_ok());
    }
    for k in [Kind::Decision, Kind::Gotcha, Kind::Note] {
        let err = k.validate_for_scope(Scope::Global).unwrap_err();
        assert!(err.contains("rule, pattern, tool"), "err={err}");
    }

    assert_eq!(Kind::Rule.dir_name(), "_rules");
    assert_eq!(Kind::Decision.dir_name(), "decisions");
    assert_eq!(Kind::Gotcha.dir_name(), "gotchas");
    assert_eq!(Kind::Note.dir_name(), "notes");
    assert_eq!(Kind::Pattern.dir_name(), "patterns");
    assert_eq!(Kind::Tool.dir_name(), "tools");
}

#[test]
fn slug_normalization_and_traversal_rejection() {
    assert_eq!(normalize_slug("MCP_Stdio 2").unwrap(), "mcp-stdio-2");
    assert_eq!(
        normalize_slug("  ---SQLite---WAL--- ").unwrap(),
        "sqlite-wal"
    );

    assert!(normalize_slug("").is_err());
    assert!(normalize_slug("---").is_err());
    assert!(normalize_slug("../secret").is_err());
    assert!(normalize_slug("a/b").is_err());
    assert!(normalize_slug("a\\b").is_err());
    assert!(normalize_slug("foo..bar").is_err());
}

#[test]
fn frontmatter_roundtrip_with_special_yaml_chars() {
    let page = Page {
        meta: PageMeta {
            scope: Scope::Project,
            project_id: Some("acme--demo".to_owned()),
            kind: Kind::Decision,
            slug: "mcp-stdio".to_owned(),
            rel_path: "decisions/mcp-stdio.md".to_owned(),
            page_ref: "project:decisions/mcp-stdio.md".to_owned(),
            title: "Use stdio: JSON-RPC #1 \"quoted\"".to_owned(),
            summary: "Zero-network stdio transport: avoids port conflicts & binds cleanly.".to_owned(),
            tags: vec!["mcp".to_owned(), "stdio".to_owned()],
            links: vec![
                "global:patterns/sqlite-wal.md".to_owned(),
                "gotchas/locking.md".to_owned(),
            ],
            updated_at: "2026-12-13".to_owned(),
            expires_at: Some("2027-01-15".to_owned()),
        },
        body: "# Rationale\n\nSee [[gotchas/locking.md]] and [SQLite WAL](global:patterns/sqlite-wal.md).\n\n```\n[[ignored-in-code-block]]\n```".to_owned(),
    };

    let rendered = render_markdown(&page);
    let parsed = parse_markdown(
        &rendered,
        PathHint {
            scope: Scope::Project,
            project_id: Some("acme--demo"),
            kind: Kind::Decision,
            slug: "mcp-stdio",
            rel_path: "decisions/mcp-stdio.md",
            fallback_updated_at: "2026-01-01",
        },
    )
    .expect("parse rendered markdown");

    assert_eq!(parsed.meta.title, page.meta.title);
    assert_eq!(parsed.meta.summary, page.meta.summary);
    assert_eq!(parsed.meta.tags, page.meta.tags);
    assert_eq!(parsed.meta.updated_at, "2026-12-13");
    assert_eq!(parsed.meta.expires_at.as_deref(), Some("2027-01-15"));
    assert!(
        parsed
            .meta
            .links
            .contains(&"global:patterns/sqlite-wal.md".to_owned())
    );
    assert!(parsed.meta.links.contains(&"gotchas/locking.md".to_owned()));
    assert!(
        !parsed
            .meta
            .links
            .contains(&"ignored-in-code-block".to_owned())
    );
}

#[test]
fn manual_markdown_without_or_with_partial_frontmatter_derives_fallbacks() {
    // 1. Completely missing frontmatter.
    let raw = "# Manual Gotcha Heading\n\nFirst prose paragraph explaining the manual edit.\n\nSecond paragraph with [[decisions/mcp-stdio|MCP Decision]] and [Tool Guide](tools/cargo.md#top) and [External](https://example.com/a.md).\n";
    let parsed = parse_markdown(
        raw,
        PathHint {
            scope: Scope::Project,
            project_id: Some("repo-1"),
            kind: Kind::Gotcha,
            slug: "manual-gotcha",
            rel_path: "gotchas/manual-gotcha.md",
            fallback_updated_at: "2026-12-13",
        },
    )
    .expect("parse plain markdown");

    assert_eq!(parsed.meta.title, "Manual Gotcha Heading");
    assert_eq!(
        parsed.meta.summary,
        "First prose paragraph explaining the manual edit."
    );
    assert_eq!(parsed.meta.updated_at, "2026-12-13");
    assert_eq!(parsed.meta.kind, Kind::Gotcha);
    assert_eq!(
        parsed.meta.links,
        vec![
            "decisions/mcp-stdio".to_owned(),
            "tools/cargo.md".to_owned()
        ]
    );

    // 2. Partial frontmatter with multiline YAML tag list and no title/heading.
    let partial = "---\ntags:\n  - Rust\n  - SQLite\n  - rust\n---\n\nJust a body paragraph with no heading.\n";
    let parsed2 = parse_markdown(
        partial,
        PathHint {
            scope: Scope::Global,
            project_id: None,
            kind: Kind::Pattern,
            slug: "sqlite-wal-mode",
            rel_path: "patterns/sqlite-wal-mode.md",
            fallback_updated_at: "2026-12-10",
        },
    )
    .expect("parse partial frontmatter");

    assert_eq!(parsed2.meta.title, "sqlite wal mode");
    assert_eq!(
        parsed2.meta.summary,
        "Just a body paragraph with no heading."
    );
    assert_eq!(
        parsed2.meta.tags,
        vec!["rust".to_owned(), "sqlite".to_owned()]
    );
    assert_eq!(parsed2.meta.page_ref, "global:patterns/sqlite-wal-mode.md");
}

#[test]
fn excerpts_and_expiration_and_link_extraction() {
    let long_summary = "word ".repeat(80);
    let long_body = "detail ".repeat(120);
    let page = Page {
        meta: PageMeta {
            scope: Scope::Project,
            project_id: Some("p".to_owned()),
            kind: Kind::Note,
            slug: "long".to_owned(),
            rel_path: "notes/long.md".to_owned(),
            page_ref: "project:notes/long.md".to_owned(),
            title: "Long".to_owned(),
            summary: long_summary,
            tags: vec![],
            links: vec![],
            updated_at: "2026-12-13".to_owned(),
            expires_at: None,
        },
        body: long_body,
    };

    assert!(excerpt_l0(&page).chars().count() <= EXCERPT_L0_MAX_CHARS);
    assert!(excerpt_l1(&page).chars().count() <= EXCERPT_L1_MAX_CHARS);

    let links = extract_links(
        "Ref [[a/b.md#sec]] and [[a/b.md]] and [x](./c/d.md)",
        &["e/f.md".to_owned()],
    );
    assert_eq!(links, vec!["e/f.md", "a/b.md", "c/d.md"]);

    assert!(is_expired(Some("2026-12-12"), "2026-12-13"));
    assert!(!is_expired(Some("2026-12-13"), "2026-12-13"));
    assert!(!is_expired(Some("2026-12-14"), "2026-12-13"));
    assert!(!is_expired(None, "2026-12-13"));
}

#[test]
fn handoff_markdown_roundtrip() {
    let h = Handoff {
        id: "20261213T120000Z-0001".to_owned(),
        status: HandoffStatus::Pending,
        title: "Wire CLI memory subcommands".to_owned(),
        summary: "Core crate is complete and tested.".to_owned(),
        next_steps: vec![
            "Add `memory` subcommand to crates/cli".to_owned(),
            "Run full workspace tests".to_owned(),
        ],
        files: vec!["crates/memory/src/lib.rs".to_owned()],
        from_agent: Some("claude".to_owned()),
        created_at: "2026-12-13T12:00:00Z".to_owned(),
        updated_at: "2026-12-13T12:00:00Z".to_owned(),
    };
    let md = render_handoff_markdown(&h);
    let parsed = parse_handoff_markdown(&md, "fallback", "2026-01-01T00:00:00Z").unwrap();
    assert_eq!(parsed, h);
}

#[test]
fn rrf_fuse_applies_project_boost_and_deterministic_ordering() {
    let list1 = vec![
        "global:patterns/a.md".to_owned(),
        "project:p1:notes/b.md".to_owned(),
    ];
    let list2 = vec!["project:p1:notes/b.md".to_owned()];

    let fused = rrf_fuse(&[&list1, &list2], |k| k.starts_with("project:p1:"));
    assert_eq!(fused[0].0, "project:p1:notes/b.md");
    assert_eq!(fused[1].0, "global:patterns/a.md");

    // Equal single-list rank 1: project gets 1.5x boost over global.
    let single_proj = vec!["project:p1:notes/x.md".to_owned()];
    let single_glob = vec!["global:patterns/x.md".to_owned()];
    let fused2 = rrf_fuse(&[&single_proj, &single_glob], |k| k.starts_with("project:"));
    assert_eq!(fused2[0].0, "project:p1:notes/x.md");
    assert!((fused2[0].1 / fused2[1].1 - PROJECT_SCOPE_BOOST).abs() < 1e-9);
}

#[test]
fn project_id_normalization_and_git_discovery() {
    assert_eq!(
        normalize_git_remote_url("git@github.com:DanielFaria/agent-monitor.git").as_deref(),
        Some("danielfaria--agent-monitor")
    );
    assert_eq!(
        normalize_git_remote_url("https://github.com/acme/my_repo.git").as_deref(),
        Some("acme--my-repo")
    );
    assert_eq!(
        normalize_git_remote_url("ssh://git@gitlab.example.com:2222/org/sub/service.git")
            .as_deref(),
        Some("org--sub--service")
    );

    // 1. Standard git repo discovered from nested subdirectory.
    let tmp = TempDir::new("git-repo");
    let repo = tmp.path().join("my-repo");
    let nested = repo.join("src").join("nested");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = git@github.com:Acme/Widget.git\n",
    )
    .unwrap();
    assert_eq!(resolve_project_id(&nested), "acme--widget");

    // 2. Git worktree `.git` file pointing to gitdir + commondir.
    let wt_root = TempDir::new("git-worktree");
    let main_git = wt_root.path().join("main/.git");
    let wt_gitdir = main_git.join("worktrees/feat-x");
    let wt_checkout = wt_root.path().join("wt-feat-x");
    fs::create_dir_all(&wt_gitdir).unwrap();
    fs::create_dir_all(&wt_checkout).unwrap();
    fs::write(
        main_git.join("config"),
        "[remote \"origin\"]\n\turl = https://github.com/Org/WorktreeRepo.git\n",
    )
    .unwrap();
    fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
    fs::write(
        wt_checkout.join(".git"),
        format!("gitdir: {}\n", wt_gitdir.display()),
    )
    .unwrap();
    assert_eq!(resolve_project_id(&wt_checkout), "org--worktreerepo");

    // 3. Non-git directory fallback: `<dir_name>-<8-hex>`.
    let plain = TempDir::new("non-git");
    let app_dir = plain.path().join("Scratch_App");
    fs::create_dir_all(&app_dir).unwrap();
    let pid = resolve_project_id(&app_dir);
    assert!(pid.starts_with("scratch-app-"), "pid={pid}");
    let hex_suffix = pid.strip_prefix("scratch-app-").unwrap();
    assert_eq!(hex_suffix.len(), 8);
    assert!(hex_suffix.chars().all(|c| c.is_ascii_hexdigit()));
    // Deterministic on repeated calls.
    assert_eq!(resolve_project_id(&app_dir), pid);
}

#[test]
fn xdg_default_dirs_resolution() {
    assert_eq!(
        vault_dir_from_env(Some("/custom/xdg"), Some("/home/u")),
        PathBuf::from("/custom/xdg/agent-manager/memory")
    );
    assert_eq!(
        vault_dir_from_env(Some(""), Some("/home/u")),
        PathBuf::from("/home/u/.local/share/agent-manager/memory")
    );
    assert_eq!(
        agy_bundle_dir_from_env(None, Some("/home/u")),
        PathBuf::from("/home/u/.local/share/agent-manager/agy-bundle")
    );
}
