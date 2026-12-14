//! CLI execution handlers for `agent-manager mcp` and `agent-manager memory ...`.

use memory::{
    CreateHandoffInput, InstallAgent, InstallMemoryOptions, Kind, McpServerConfig, MemoryStore,
    Scope, SearchScope, UninstallMemoryOptions, UsageEventInput, UsageSource, WritePageInput,
    install_memory, render_markdown, resolve_project_id, run_hook_capture, run_hook_prompt,
    run_hook_session_start, run_hook_tool_use, uninstall_memory,
};
use memory_web::WebConfig;
use monitor::tui::config::config_from_environment;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Options parsed for `agent-manager mcp` and `agent-manager memory mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOptions {
    pub project_dir: PathBuf,
    pub project_explicit: bool,
    pub vault_dir: Option<PathBuf>,
    pub require_env: Option<String>,
    pub agent: Option<String>,
}

/// Options parsed for `agent-manager install memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallMemoryCliOptions {
    pub agents: Vec<InstallAgent>,
    pub vault_dir: Option<PathBuf>,
    pub bin_path: Option<PathBuf>,
    pub include_rules: bool,
    pub include_permissions: bool,
    pub include_hooks: bool,
    pub dry_run: bool,
}

/// Options parsed for `agent-manager uninstall memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallMemoryCliOptions {
    pub agents: Vec<InstallAgent>,
    pub include_rules: bool,
    pub include_permissions: bool,
    pub include_hooks: bool,
    pub dry_run: bool,
}

/// Subcommands under `agent-manager memory hook`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookCommand {
    SessionStart {
        agent: InstallAgent,
        vault_dir: Option<PathBuf>,
        max_chars: Option<usize>,
        fallback_cwd: PathBuf,
    },
    Prompt {
        agent: InstallAgent,
        vault_dir: Option<PathBuf>,
        max_chars: Option<usize>,
        fallback_cwd: PathBuf,
    },
    ToolUse {
        agent: InstallAgent,
        vault_dir: Option<PathBuf>,
        fallback_cwd: PathBuf,
    },
    Capture {
        agent: InstallAgent,
        event: String,
        vault_dir: Option<PathBuf>,
        fallback_cwd: PathBuf,
    },
}

/// Subcommands under `agent-manager memory handoff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffCommand {
    Create {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        title: String,
        summary: String,
        next_steps: Vec<String>,
        files: Vec<String>,
        from_agent: Option<String>,
    },
    Accept {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        id: Option<String>,
    },
    Cancel {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        id: Option<String>,
    },
    List {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        all: bool,
    },
}

/// Subcommands under `agent-manager memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCommand {
    Mcp(McpOptions),
    Brief {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        max_chars: usize,
    },
    Search {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        scope: SearchScope,
        limit: usize,
        query: String,
    },
    Read {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        page_ref: String,
    },
    Write {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        scope: Scope,
        kind: Kind,
        slug: String,
        title: String,
        summary: String,
        body: Option<String>,
        body_stdin: bool,
        tags: Vec<String>,
        links: Vec<String>,
        expires_at: Option<String>,
    },
    Delete {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        page_ref: String,
    },
    List {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        scope: SearchScope,
    },
    Reindex {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        all: bool,
    },
    Path {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
    },
    Web {
        project_dir: PathBuf,
        vault_dir: Option<PathBuf>,
        port: u16,
        open: bool,
        days: usize,
    },
    Handoff(HandoffCommand),
    Hook(HookCommand),
}

/// Resolves the memory vault directory using precedence:
/// 1. Explicit `--vault DIR`
/// 2. `[memory].vault_dir` in `config.toml`
/// 3. `$XDG_DATA_HOME/agent-manager/memory` or `$HOME/.local/share/agent-manager/memory`
pub fn resolve_vault_dir(explicit_vault: Option<&Path>) -> Result<PathBuf, String> {
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let xdg_data = std::env::var("XDG_DATA_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_vault_dir_with_env(
        explicit_vault,
        xdg_config.as_deref(),
        xdg_data.as_deref(),
        home.as_deref(),
    )
}

fn resolve_vault_dir_with_env(
    explicit_vault: Option<&Path>,
    xdg_config: Option<&str>,
    xdg_data: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(dir) = explicit_vault {
        return Ok(dir.to_path_buf());
    }
    let home_path = home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let cfg = config_from_environment(xdg_config, home_path.as_deref());
    if let Some(dir) = cfg.memory.vault_dir {
        return Ok(dir);
    }
    let has_xdg_data = xdg_data.map(str::trim).is_some_and(|s| !s.is_empty());
    if !has_xdg_data && home_path.is_none() {
        return Err(
            "cannot resolve memory vault directory: set HOME, XDG_DATA_HOME, [memory].vault_dir, or pass --vault"
                .to_owned(),
        );
    }
    Ok(memory::vault_dir_from_env(xdg_data, home))
}

/// Runs the newline-delimited JSON-RPC 2.0 MCP stdio server.
pub fn run_mcp(opts: &McpOptions) -> Result<u8, String> {
    let vault_dir = resolve_vault_dir(opts.vault_dir.as_deref())?;
    let cfg = McpServerConfig {
        project_dir: opts.project_dir.clone(),
        project_explicit: opts.project_explicit,
        vault_dir,
        require_env: opts.require_env.clone(),
        agent: opts.agent.clone(),
    };
    memory::run_stdio(cfg, io::stdin().lock(), io::stdout().lock())
        .map_err(|e| format!("mcp server I/O error: {e}"))?;
    Ok(0)
}

/// Installs the `agent-memory` stdio MCP server (and optional managed routing rules)
/// into the selected user-level agent configuration files.
pub fn run_install_memory(opts: &InstallMemoryCliOptions) -> Result<u8, String> {
    let home_dir = resolve_home_dir()?;
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let bin_path = resolve_install_bin_path(opts.bin_path.as_deref());
    let agents = if opts.agents.is_empty() {
        InstallAgent::ALL.to_vec()
    } else {
        opts.agents.clone()
    };

    let changes = install_memory(&InstallMemoryOptions {
        agents,
        bin_path,
        vault_dir: opts.vault_dir.clone(),
        include_rules: opts.include_rules,
        include_permissions: opts.include_permissions,
        include_hooks: opts.include_hooks,
        dry_run: opts.dry_run,
        home_dir,
        xdg_config_home,
    })?;

    if opts.dry_run {
        println!("dry-run: planned changes (no files written)");
    }
    for change in &changes {
        println!(
            "[{}] {:<9} {} ({})",
            change.agent.as_str(),
            change.kind.as_str(),
            change.path.display(),
            change.detail
        );
    }
    Ok(0)
}

/// Removes the `agent-memory` stdio MCP server (and optional managed routing rules)
/// from the selected user-level agent configuration files.
pub fn run_uninstall_memory(opts: &UninstallMemoryCliOptions) -> Result<u8, String> {
    let home_dir = resolve_home_dir()?;
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let agents = if opts.agents.is_empty() {
        InstallAgent::ALL.to_vec()
    } else {
        opts.agents.clone()
    };

    let changes = uninstall_memory(&UninstallMemoryOptions {
        agents,
        include_rules: opts.include_rules,
        include_permissions: opts.include_permissions,
        include_hooks: opts.include_hooks,
        dry_run: opts.dry_run,
        home_dir,
        xdg_config_home,
    })?;

    if opts.dry_run {
        println!("dry-run: planned changes (no files written)");
    }
    for change in &changes {
        println!(
            "[{}] {:<9} {} ({})",
            change.agent.as_str(),
            change.kind.as_str(),
            change.path.display(),
            change.detail
        );
    }
    Ok(0)
}

fn resolve_home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set; cannot locate user agent config directories".to_owned())
}

fn resolve_install_bin_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    std::env::current_exe()
        .ok()
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .unwrap_or_else(|| PathBuf::from("agent-manager"))
}

/// Executes an `agent-manager memory <subcommand>` invocation.
pub fn run_memory(cmd: &MemoryCommand) -> Result<u8, String> {
    match cmd {
        MemoryCommand::Mcp(opts) => run_mcp(opts),
        MemoryCommand::Brief {
            project_dir,
            vault_dir,
            max_chars,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let briefing = store.brief(&project_id, *max_chars)?;
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_brief".to_owned(),
                action: None,
                scope: None,
                page_ref: None,
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: Some(briefing.stats.chars),
                budget_chars: Some(briefing.stats.max_chars),
                truncated: Some(briefing.stats.chars >= briefing.stats.max_chars.saturating_sub(8)),
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            print!("{}", briefing.rendered);
            if !briefing.rendered.ends_with('\n') {
                println!();
            }
            Ok(0)
        }
        MemoryCommand::Search {
            project_dir,
            vault_dir,
            scope,
            limit,
            query,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let hits = store.search(&project_id, query, *scope, *limit)?;
            let top_refs = hits.iter().take(10).map(|h| h.page_ref.clone()).collect();
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_search".to_owned(),
                action: None,
                scope: Some(scope.as_str().to_owned()),
                page_ref: None,
                query: Some(query.clone()),
                hit_count: Some(hits.len()),
                top_refs,
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            if hits.is_empty() {
                println!("No memory matches found.");
                return Ok(0);
            }
            for hit in hits {
                println!(
                    "[{}] {}  (score: {:.4})",
                    hit.scope.as_str(),
                    hit.page_ref,
                    hit.score
                );
                println!("  Title: {}", hit.title);
                if !hit.tags.is_empty() {
                    println!("  Tags: {}", hit.tags.join(", "));
                }
                if !hit.snippet.trim().is_empty() {
                    println!("  Snippet: {}", hit.snippet.trim());
                }
            }
            Ok(0)
        }
        MemoryCommand::Read {
            project_dir,
            vault_dir,
            page_ref,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let page = store.read_page(&project_id, page_ref)?;
            let rendered = render_markdown(&page);
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_read".to_owned(),
                action: None,
                scope: Some(page.meta.scope.as_str().to_owned()),
                page_ref: Some(page.meta.page_ref.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: Some(rendered.chars().count()),
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            print!("{rendered}");
            if !rendered.ends_with('\n') {
                println!();
            }
            Ok(0)
        }
        MemoryCommand::Write {
            project_dir,
            vault_dir,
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
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let body_text = if *body_stdin {
                let mut buf = String::new();
                io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("failed to read body from stdin: {e}"))?;
                buf
            } else {
                body.clone().unwrap_or_default()
            };
            let existed = store.vault().page_exists(&project_id, *scope, *kind, slug);
            let started = Instant::now();
            let page = store.write_page(
                &project_id,
                WritePageInput {
                    scope: *scope,
                    kind: *kind,
                    slug: slug.clone(),
                    title: title.clone(),
                    summary: summary.clone(),
                    body: body_text,
                    tags: tags.clone(),
                    links: links.clone(),
                    expires_at: expires_at.clone(),
                },
            )?;
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_write".to_owned(),
                action: Some(if existed { "update" } else { "create" }.to_owned()),
                scope: Some(page.meta.scope.as_str().to_owned()),
                page_ref: Some(page.meta.page_ref.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            println!("{}", page.meta.page_ref);
            Ok(0)
        }
        MemoryCommand::Delete {
            project_dir,
            vault_dir,
            page_ref,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let deleted = store.delete_page(&project_id, page_ref)?;
            if !deleted {
                return Err(format!("memory page not found: {page_ref}"));
            }
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_delete".to_owned(),
                action: Some("delete".to_owned()),
                scope: None,
                page_ref: Some(page_ref.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            println!("deleted {page_ref}");
            Ok(0)
        }
        MemoryCommand::List {
            project_dir,
            vault_dir,
            scope,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let pages = store.list_pages(&project_id, *scope)?;
            if pages.is_empty() {
                println!("No memory pages found.");
                return Ok(0);
            }
            for page in pages {
                println!(
                    "{}\t{}\t{}\t{}",
                    page.meta.page_ref,
                    page.meta.kind.as_str(),
                    page.meta.updated_at,
                    page.meta.title
                );
            }
            Ok(0)
        }
        MemoryCommand::Reindex {
            project_dir,
            vault_dir,
            all,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let stats = if *all {
                store.reindex(None)?
            } else {
                let project_id = resolve_project_id(project_dir);
                store.reindex(Some(&project_id))?
            };
            println!(
                "reindexed: indexed={} removed={} unchanged={}",
                stats.indexed, stats.removed, stats.unchanged
            );
            Ok(0)
        }
        MemoryCommand::Path {
            project_dir,
            vault_dir,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let project_id = resolve_project_id(project_dir);
            println!("vault: {}", vault.display());
            println!("project_id: {project_id}");
            println!(
                "project_dir: {}",
                vault.join("projects").join(&project_id).display()
            );
            println!("global_dir: {}", vault.join("_global").display());
            Ok(0)
        }
        MemoryCommand::Web {
            project_dir,
            vault_dir,
            port,
            open,
            days,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let mut cfg =
                WebConfig::with_default_platform_roots(vault, project_dir.clone(), *port, *open);
            cfg.default_days = *days;
            memory_web::serve(cfg)?;
            Ok(0)
        }
        MemoryCommand::Handoff(hcmd) => run_handoff(hcmd),
        MemoryCommand::Hook(hook_cmd) => run_hook(hook_cmd),
    }
}

fn run_hook(cmd: &HookCommand) -> Result<u8, String> {
    let mut stdin_buf = String::new();
    let _ = io::stdin().read_to_string(&mut stdin_buf);
    let output = match cmd {
        HookCommand::SessionStart {
            agent,
            vault_dir,
            max_chars,
            fallback_cwd,
        } => match resolve_vault_dir(vault_dir.as_deref()) {
            Ok(vault) => {
                run_hook_session_start(*agent, &vault, &stdin_buf, fallback_cwd, *max_chars)
            }
            Err(_) => "{}\n".to_owned(),
        },
        HookCommand::Prompt {
            agent,
            vault_dir,
            max_chars,
            fallback_cwd,
        } => match resolve_vault_dir(vault_dir.as_deref()) {
            Ok(vault) => run_hook_prompt(*agent, &vault, &stdin_buf, fallback_cwd, *max_chars),
            Err(_) => "{}\n".to_owned(),
        },
        HookCommand::ToolUse {
            agent,
            vault_dir,
            fallback_cwd,
        } => match resolve_vault_dir(vault_dir.as_deref()) {
            Ok(vault) => run_hook_tool_use(*agent, &vault, &stdin_buf, fallback_cwd),
            Err(_) => "{}\n".to_owned(),
        },
        HookCommand::Capture {
            agent,
            event,
            vault_dir,
            fallback_cwd,
        } => match resolve_vault_dir(vault_dir.as_deref()) {
            Ok(vault) => run_hook_capture(*agent, event, &vault, &stdin_buf, fallback_cwd),
            Err(_) => "{}\n".to_owned(),
        },
    };
    print!("{output}");
    Ok(0)
}

fn run_handoff(cmd: &HandoffCommand) -> Result<u8, String> {
    match cmd {
        HandoffCommand::Create {
            project_dir,
            vault_dir,
            title,
            summary,
            next_steps,
            files,
            from_agent,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let handoff = store.create_handoff(
                &project_id,
                CreateHandoffInput {
                    title: title.clone(),
                    summary: summary.clone(),
                    next_steps: next_steps.clone(),
                    files: files.clone(),
                    from_agent: from_agent.clone(),
                },
            )?;
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_handoff".to_owned(),
                action: Some("create".to_owned()),
                scope: None,
                page_ref: Some(handoff.id.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            println!(
                "created handoff {} ({}): {}",
                handoff.id,
                handoff.status.as_str(),
                handoff.title
            );
            Ok(0)
        }
        HandoffCommand::Accept {
            project_dir,
            vault_dir,
            id,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let handoff = store.accept_handoff(&project_id, id.as_deref())?;
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_handoff".to_owned(),
                action: Some("accept".to_owned()),
                scope: None,
                page_ref: Some(handoff.id.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            println!("accepted handoff {}: {}", handoff.id, handoff.title);
            Ok(0)
        }
        HandoffCommand::Cancel {
            project_dir,
            vault_dir,
            id,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let started = Instant::now();
            let handoff = store.cancel_handoff(&project_id, id.as_deref())?;
            let _ = store.record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Cli,
                agent: "cli".to_owned(),
                session_key: None,
                project_id,
                tool: "memory_handoff".to_owned(),
                action: Some("cancel".to_owned()),
                scope: None,
                page_ref: Some(handoff.id.clone()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: Some(started.elapsed().as_millis() as u64),
                ok: true,
            });
            println!("cancelled handoff {}: {}", handoff.id, handoff.title);
            Ok(0)
        }
        HandoffCommand::List {
            project_dir,
            vault_dir,
            all,
        } => {
            let vault = resolve_vault_dir(vault_dir.as_deref())?;
            let store = MemoryStore::open(&vault)?;
            let project_id = resolve_project_id(project_dir);
            let handoffs = store.list_handoffs(&project_id, *all)?;
            if handoffs.is_empty() {
                println!("No handoffs found.");
                return Ok(0);
            }
            for h in handoffs {
                println!(
                    "{}\t{}\t{}\t{}",
                    h.id,
                    h.status.as_str(),
                    h.updated_at,
                    h.title
                );
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_resolution_precedence_and_error_without_env() {
        let explicit = PathBuf::from("/custom/vault");
        assert_eq!(
            resolve_vault_dir_with_env(Some(&explicit), None, None, None).unwrap(),
            explicit
        );

        assert_eq!(
            resolve_vault_dir_with_env(None, None, Some("/xdg/data"), Some("/home/u")).unwrap(),
            PathBuf::from("/xdg/data/agent-manager/memory")
        );

        assert_eq!(
            resolve_vault_dir_with_env(None, None, None, Some("/home/u")).unwrap(),
            PathBuf::from("/home/u/.local/share/agent-manager/memory")
        );

        let err = resolve_vault_dir_with_env(None, None, None, None).unwrap_err();
        assert!(
            err.contains("cannot resolve memory vault directory"),
            "{err}"
        );
    }
}
