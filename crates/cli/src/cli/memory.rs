use super::{
    ArgCursor, Command, DEFAULT_MEMORY_SEARCH_LIMIT, INSTALL_USAGE, MCP_USAGE, MEMORY_USAGE,
    UNINSTALL_USAGE,
};
use crate::memory_cli::{
    HandoffCommand, HookCommand, InstallMemoryCliOptions, McpOptions, MemoryCommand,
    UninstallMemoryCliOptions,
};
use memory::{
    DEFAULT_ANALYTICS_DAYS, DEFAULT_BRIEF_MAX_CHARS, DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
    FeedbackVerdict, InstallAgent, Kind, Scope, SearchScope,
};
use memory_web::DEFAULT_WEB_PORT;
use std::path::PathBuf;

pub(super) fn parse_mcp(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    match parse_mcp_options(args, current_dir)? {
        Some(opts) => Ok(Command::Mcp(opts)),
        None => Ok(Command::McpHelp),
    }
}

fn parse_install_agents(raw: &str, usage: &str) -> Result<Vec<InstallAgent>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("all") {
            for agent in InstallAgent::ALL {
                if !out.contains(&agent) {
                    out.push(agent);
                }
            }
            continue;
        }
        let Some(agent) = InstallAgent::parse(trimmed) else {
            return Err(format!(
                "invalid --agent '{trimmed}': expected all, claude, agy, antigravity, opencode, or codex\n{usage}"
            ));
        };
        if !out.contains(&agent) {
            out.push(agent);
        }
    }
    if out.is_empty() {
        return Err(format!("--agent cannot be empty\n{usage}"));
    }
    Ok(out)
}

pub(super) fn parse_install(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, INSTALL_USAGE);
    let Some(target) = cursor.next_arg() else {
        return Err(cursor.err("missing install target (expected 'memory')"));
    };
    match target.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::InstallHelp),
        "memory" => {}
        other => {
            return Err(cursor.err(format!(
                "unknown install target '{other}' (expected 'memory')"
            )));
        }
    }

    let mut agents: Vec<InstallAgent> = Vec::new();
    let mut vault_dir: Option<PathBuf> = None;
    let mut bin_path: Option<PathBuf> = None;
    let mut include_rules = true;
    let mut include_permissions = true;
    let mut include_hooks = true;
    let mut dry_run = false;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::InstallHelp),
            "--agent" => {
                for agent in parse_install_agents(&cursor.require_value("--agent")?, INSTALL_USAGE)?
                {
                    if !agents.contains(&agent) {
                        agents.push(agent);
                    }
                }
            }
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--bin" => bin_path = Some(cursor.require_path("--bin")?),
            "--no-rules" => include_rules = false,
            "--no-permissions" => include_permissions = false,
            "--no-hooks" => include_hooks = false,
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown install option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    if agents.is_empty() {
        agents = InstallAgent::ALL.to_vec();
    }

    Ok(Command::InstallMemory(InstallMemoryCliOptions {
        agents,
        vault_dir,
        bin_path,
        include_rules,
        include_permissions,
        include_hooks,
        dry_run,
    }))
}

pub(super) fn parse_uninstall(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, UNINSTALL_USAGE);
    let Some(target) = cursor.next_arg() else {
        return Err(cursor.err("missing uninstall target (expected 'memory')"));
    };
    match target.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::UninstallHelp),
        "memory" => {}
        other => {
            return Err(cursor.err(format!(
                "unknown uninstall target '{other}' (expected 'memory')"
            )));
        }
    }

    let mut agents: Vec<InstallAgent> = Vec::new();
    let mut include_rules = true;
    let mut include_permissions = true;
    let mut include_hooks = true;
    let mut dry_run = false;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::UninstallHelp),
            "--agent" => {
                for agent in
                    parse_install_agents(&cursor.require_value("--agent")?, UNINSTALL_USAGE)?
                {
                    if !agents.contains(&agent) {
                        agents.push(agent);
                    }
                }
            }
            "--no-rules" => include_rules = false,
            "--no-permissions" => include_permissions = false,
            "--no-hooks" => include_hooks = false,
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown uninstall option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    if agents.is_empty() {
        agents = InstallAgent::ALL.to_vec();
    }

    Ok(Command::UninstallMemory(UninstallMemoryCliOptions {
        agents,
        include_rules,
        include_permissions,
        include_hooks,
        dry_run,
    }))
}

fn parse_mcp_options(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Option<McpOptions>, String> {
    let mut cursor = ArgCursor::new(args, MCP_USAGE);
    let mut project_dir = current_dir;
    let mut project_explicit = false;
    let mut vault_dir: Option<PathBuf> = None;
    let mut require_env: Option<String> = None;
    let mut agent: Option<String> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(None),
            "--project" => {
                project_dir = cursor.require_path("--project")?;
                project_explicit = true;
            }
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--require-env" => require_env = Some(cursor.require_non_empty("--require-env")?),
            "--agent" => agent = Some(cursor.require_non_empty("--agent")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown mcp option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Some(McpOptions {
        project_dir,
        project_explicit,
        vault_dir,
        require_env,
        agent,
    }))
}

pub(super) fn parse_memory(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let Some(subcmd) = args.next() else {
        return Err(format!("missing memory subcommand\n{MEMORY_USAGE}"));
    };
    match subcmd.as_str() {
        "-h" | "--help" | "help" => Ok(Command::MemoryHelp),
        "mcp" => match parse_mcp_options(args, current_dir)? {
            Some(opts) => Ok(Command::Memory(MemoryCommand::Mcp(opts))),
            None => Ok(Command::McpHelp),
        },
        "brief" => parse_memory_brief(args, current_dir),
        "search" => parse_memory_search(args, current_dir),
        "read" => parse_memory_read(args, current_dir),
        "write" => parse_memory_write(args, current_dir),
        "delete" => parse_memory_delete(args, current_dir),
        "list" => parse_memory_list(args, current_dir),
        "reindex" => parse_memory_reindex(args, current_dir),
        "feedback" => parse_memory_feedback(args, current_dir),
        "prune" => parse_memory_prune(args, current_dir),
        "path" => parse_memory_path(args, current_dir),
        "web" => parse_memory_web(args, current_dir),
        "handoff" => parse_memory_handoff(args, current_dir),
        "hook" => parse_memory_hook(args, current_dir),
        other => Err(format!(
            "unknown memory subcommand: {other}\n{MEMORY_USAGE}"
        )),
    }
}

fn parse_memory_hook(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let Some(subcmd) = cursor.next_arg() else {
        return Err(cursor.err(
            "missing hook subcommand (expected 'session-start', 'prompt', 'tool-use', or 'capture')",
        ));
    };
    if matches!(subcmd.as_str(), "-h" | "--help" | "help") {
        return Ok(Command::MemoryHelp);
    }

    let mut agent: Option<InstallAgent> = None;
    let mut vault_dir: Option<PathBuf> = None;
    let mut max_chars: Option<usize> = None;
    let mut event = "stop".to_owned();

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--agent" => {
                let raw = cursor.require_value("--agent")?;
                let Some(parsed) = InstallAgent::parse(&raw) else {
                    return Err(cursor.err(format!(
                        "invalid --agent '{raw}': expected claude, agy, antigravity, opencode, or codex"
                    )));
                };
                agent = Some(parsed);
            }
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--max-chars" if matches!(subcmd.as_str(), "session-start" | "prompt") => {
                let raw = cursor.require_value("--max-chars")?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| cursor.err(format!("invalid --max-chars '{raw}'")))?;
                max_chars = Some(parsed);
            }
            "--event" if subcmd == "capture" => {
                event = cursor.require_non_empty("--event")?;
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown hook option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    let agent = agent.unwrap_or(InstallAgent::Claude);
    match subcmd.as_str() {
        "session-start" => Ok(Command::Memory(MemoryCommand::Hook(
            HookCommand::SessionStart {
                agent,
                vault_dir,
                max_chars,
                fallback_cwd: current_dir,
            },
        ))),
        "prompt" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Prompt {
            agent,
            vault_dir,
            max_chars,
            fallback_cwd: current_dir,
        }))),
        "tool-use" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::ToolUse {
            agent,
            vault_dir,
            fallback_cwd: current_dir,
        }))),
        "capture" => Ok(Command::Memory(MemoryCommand::Hook(HookCommand::Capture {
            agent,
            event,
            vault_dir,
            fallback_cwd: current_dir,
        }))),
        other => Err(cursor.err(format!(
            "unknown hook subcommand '{other}' (expected 'session-start', 'prompt', 'tool-use', or 'capture')"
        ))),
    }
}

fn parse_memory_brief(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut max_chars = DEFAULT_BRIEF_MAX_CHARS;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--max-chars" => max_chars = cursor.require_positive_usize("--max-chars")?,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory brief option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Brief {
        project_dir,
        vault_dir,
        max_chars,
    }))
}

fn parse_memory_search(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = SearchScope::All;
    let mut limit = DEFAULT_MEMORY_SEARCH_LIMIT;
    let mut query_parts: Vec<String> = Vec::new();
    let mut literal_only = false;

    while let Some(token) = cursor.next_arg() {
        if literal_only {
            query_parts.push(token);
            continue;
        }
        match token.as_str() {
            "--" => literal_only = true,
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--scope" => {
                let raw = cursor.require_value("--scope")?;
                scope = SearchScope::parse(&raw).map_err(|e| cursor.err(e))?;
            }
            "--limit" => limit = cursor.require_positive_usize("--limit")?,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory search option: {other}")));
            }
            word => query_parts.push(word.to_owned()),
        }
    }

    let query = query_parts.join(" ");
    if query.trim().is_empty() {
        return Err(cursor.err("missing search query"));
    }

    Ok(Command::Memory(MemoryCommand::Search {
        project_dir,
        vault_dir,
        scope,
        limit,
        query,
    }))
}

fn parse_memory_page_ref_args(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
    subcmd: &str,
) -> Result<Option<(PathBuf, Option<PathBuf>, String)>, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut page_ref: Option<String> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(None),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory {subcmd} option: {other}")));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(cursor.err("page reference cannot be empty"));
                }
                if page_ref.is_some() {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
                page_ref = Some(positional.to_owned());
            }
        }
    }

    let Some(page_ref) = page_ref else {
        return Err(cursor.err("missing page reference"));
    };
    Ok(Some((project_dir, vault_dir, page_ref)))
}

fn parse_memory_read(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    match parse_memory_page_ref_args(args, current_dir, "read")? {
        Some((project_dir, vault_dir, page_ref)) => Ok(Command::Memory(MemoryCommand::Read {
            project_dir,
            vault_dir,
            page_ref,
        })),
        None => Ok(Command::MemoryHelp),
    }
}

struct MemoryWriteBuilder {
    project_dir: PathBuf,
    vault_dir: Option<PathBuf>,
    scope: Scope,
    kind: Option<Kind>,
    slug: Option<String>,
    title: Option<String>,
    summary: Option<String>,
    body: Option<String>,
    body_stdin: bool,
    tags: Vec<String>,
    links: Vec<String>,
    expires_at: Option<String>,
    pinned: bool,
}

impl MemoryWriteBuilder {
    fn new(project_dir: PathBuf) -> Self {
        Self {
            project_dir,
            vault_dir: None,
            scope: Scope::Project,
            kind: None,
            slug: None,
            title: None,
            summary: None,
            body: None,
            body_stdin: false,
            tags: Vec::new(),
            links: Vec::new(),
            expires_at: None,
            pinned: false,
        }
    }

    fn apply_token<I: Iterator<Item = String>>(
        &mut self,
        token: &str,
        cursor: &mut ArgCursor<I>,
    ) -> Result<bool, String> {
        match token {
            "-h" | "--help" => return Ok(true),
            "--project" => self.project_dir = cursor.require_path("--project")?,
            "--vault" => self.vault_dir = Some(cursor.require_path("--vault")?),
            "--scope" => {
                let raw = cursor.require_value("--scope")?;
                self.scope = Scope::parse(&raw).map_err(|e| cursor.err(e))?;
            }
            "--kind" => {
                let raw = cursor.require_value("--kind")?;
                self.kind = Some(Kind::parse(&raw).map_err(|e| cursor.err(e))?);
            }
            "--slug" => self.slug = Some(cursor.require_non_empty("--slug")?),
            "--title" => self.title = Some(cursor.require_non_empty("--title")?),
            "--summary" => self.summary = Some(cursor.require_non_empty("--summary")?),
            "--body" => self.body = Some(cursor.require_value("--body")?),
            "--body-stdin" => self.body_stdin = true,
            "--tag" => cursor.push_if_non_empty("--tag", &mut self.tags)?,
            "--link" => cursor.push_if_non_empty("--link", &mut self.links)?,
            "--expires-at" => self.expires_at = Some(cursor.require_non_empty("--expires-at")?),
            "--pinned" => self.pinned = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory write option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
        Ok(false)
    }

    fn finish(self) -> Result<Command, String> {
        if self.body.is_some() && self.body_stdin {
            return Err(format!(
                "--body cannot be combined with --body-stdin\n{MEMORY_USAGE}"
            ));
        }
        let kind = self
            .kind
            .ok_or_else(|| format!("missing required option --kind\n{MEMORY_USAGE}"))?;
        let slug = self
            .slug
            .ok_or_else(|| format!("missing required option --slug\n{MEMORY_USAGE}"))?;
        let title = self
            .title
            .ok_or_else(|| format!("missing required option --title\n{MEMORY_USAGE}"))?;
        let summary = self
            .summary
            .ok_or_else(|| format!("missing required option --summary\n{MEMORY_USAGE}"))?;

        Ok(Command::Memory(MemoryCommand::Write {
            project_dir: self.project_dir,
            vault_dir: self.vault_dir,
            scope: self.scope,
            kind,
            slug,
            title,
            summary,
            body: self.body,
            body_stdin: self.body_stdin,
            tags: self.tags,
            links: self.links,
            expires_at: self.expires_at,
            pinned: self.pinned,
        }))
    }
}

fn parse_memory_write(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut builder = MemoryWriteBuilder::new(current_dir);

    while let Some(token) = cursor.next_arg() {
        if builder.apply_token(&token, &mut cursor)? {
            return Ok(Command::MemoryHelp);
        }
    }

    builder.finish()
}

fn parse_memory_delete(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    match parse_memory_page_ref_args(args, current_dir, "delete")? {
        Some((project_dir, vault_dir, page_ref)) => Ok(Command::Memory(MemoryCommand::Delete {
            project_dir,
            vault_dir,
            page_ref,
        })),
        None => Ok(Command::MemoryHelp),
    }
}

fn parse_memory_list(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = SearchScope::All;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--scope" => {
                let raw = cursor.require_value("--scope")?;
                scope = SearchScope::parse(&raw).map_err(|e| cursor.err(e))?;
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory list option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::List {
        project_dir,
        vault_dir,
        scope,
    }))
}

fn parse_memory_reindex(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut all = false;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--all" => all = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory reindex option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Reindex {
        project_dir,
        vault_dir,
        all,
    }))
}

fn parse_memory_feedback(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut note: Option<String> = None;
    let mut page_ref: Option<String> = None;
    let mut verdict: Option<FeedbackVerdict> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--note" => note = Some(cursor.require_non_empty("--note")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory feedback option: {other}")));
            }
            positional => {
                if page_ref.is_none() {
                    if positional.trim().is_empty() {
                        return Err(cursor.err("page reference cannot be empty"));
                    }
                    page_ref = Some(positional.to_owned());
                } else if verdict.is_none() {
                    verdict = Some(FeedbackVerdict::parse(positional).map_err(|e| cursor.err(e))?);
                } else {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
            }
        }
    }

    let Some(page_ref) = page_ref else {
        return Err(cursor.err("missing page reference"));
    };
    let Some(verdict) = verdict else {
        return Err(
            cursor.err("missing feedback verdict (expected 'helpful', 'stale', or 'wrong')")
        );
    };

    Ok(Command::Memory(MemoryCommand::Feedback {
        project_dir,
        vault_dir,
        page_ref,
        verdict,
        note,
    }))
}

fn parse_memory_prune(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut scope = SearchScope::All;
    let mut checkpoint_max_age_days = DEFAULT_CHECKPOINT_MAX_AGE_DAYS;
    let mut dry_run = false;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--scope" => {
                let raw = cursor.require_value("--scope")?;
                scope = SearchScope::parse(&raw).map_err(|e| cursor.err(e))?;
            }
            "--checkpoint-days" => {
                checkpoint_max_age_days = cursor.require_positive_usize("--checkpoint-days")?;
            }
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory prune option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Prune {
        project_dir,
        vault_dir,
        scope,
        checkpoint_max_age_days,
        dry_run,
    }))
}

fn parse_memory_path(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory path option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Path {
        project_dir,
        vault_dir,
    }))
}

fn parse_memory_web(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut port = DEFAULT_WEB_PORT;
    let mut open = false;
    let mut days = DEFAULT_ANALYTICS_DAYS;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "-p" | "--port" => {
                let raw = cursor.require_value(&token)?;
                port = raw.parse::<u16>().map_err(|_| {
                    cursor.err(format!("invalid --port: {raw} (expected 0..=65535)"))
                })?;
            }
            "--open" => open = true,
            "--days" => {
                days = cursor.require_positive_usize("--days")?.clamp(1, 365);
            }
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory web option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Web {
        project_dir,
        vault_dir,
        port,
        open,
        days,
    }))
}

fn parse_memory_handoff(
    mut args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let Some(action) = args.next() else {
        return Err(format!(
            "missing handoff action (expected create, accept, cancel, or list)\n{MEMORY_USAGE}"
        ));
    };
    match action.as_str() {
        "-h" | "--help" | "help" => Ok(Command::MemoryHelp),
        "create" => parse_handoff_create(args, current_dir),
        "accept" => parse_handoff_transition(args, current_dir, "accept", true),
        "cancel" => parse_handoff_transition(args, current_dir, "cancel", false),
        "list" => parse_handoff_list(args, current_dir),
        other => Err(format!(
            "unknown memory handoff action: {other} (expected create, accept, cancel, or list)\n{MEMORY_USAGE}"
        )),
    }
}

fn parse_handoff_create(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut title: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut next_steps: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut from_agent: Option<String> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--title" => title = Some(cursor.require_non_empty("--title")?),
            "--summary" => summary = Some(cursor.require_non_empty("--summary")?),
            "--next" => cursor.push_if_non_empty("--next", &mut next_steps)?,
            "--file" => cursor.push_if_non_empty("--file", &mut files)?,
            "--from-agent" => from_agent = Some(cursor.require_non_empty("--from-agent")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory handoff create option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    let title = title.ok_or_else(|| cursor.err("missing required option --title"))?;
    let summary = summary.ok_or_else(|| cursor.err("missing required option --summary"))?;

    Ok(Command::Memory(MemoryCommand::Handoff(
        HandoffCommand::Create {
            project_dir,
            vault_dir,
            title,
            summary,
            next_steps,
            files,
            from_agent,
        },
    )))
}

fn parse_handoff_transition(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
    action: &str,
    is_accept: bool,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut id: Option<String> = None;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory handoff {action} option: {other}")));
            }
            positional => {
                if positional.trim().is_empty() {
                    return Err(cursor.err("handoff ID cannot be empty"));
                }
                if id.is_some() {
                    return Err(cursor.err(format!("unexpected argument: {positional}")));
                }
                id = Some(positional.to_owned());
            }
        }
    }

    let cmd = if is_accept {
        HandoffCommand::Accept {
            project_dir,
            vault_dir,
            id,
        }
    } else {
        HandoffCommand::Cancel {
            project_dir,
            vault_dir,
            id,
        }
    };
    Ok(Command::Memory(MemoryCommand::Handoff(cmd)))
}

fn parse_handoff_list(
    args: impl Iterator<Item = String>,
    current_dir: PathBuf,
) -> Result<Command, String> {
    let mut cursor = ArgCursor::new(args, MEMORY_USAGE);
    let mut project_dir = current_dir;
    let mut vault_dir: Option<PathBuf> = None;
    let mut all = false;

    while let Some(token) = cursor.next_arg() {
        match token.as_str() {
            "-h" | "--help" => return Ok(Command::MemoryHelp),
            "--project" => project_dir = cursor.require_path("--project")?,
            "--vault" => vault_dir = Some(cursor.require_path("--vault")?),
            "--all" => all = true,
            other if other.starts_with('-') => {
                return Err(cursor.err(format!("unknown memory handoff list option: {other}")));
            }
            other => return Err(cursor.err(format!("unexpected argument: {other}"))),
        }
    }

    Ok(Command::Memory(MemoryCommand::Handoff(
        HandoffCommand::List {
            project_dir,
            vault_dir,
            all,
        },
    )))
}
