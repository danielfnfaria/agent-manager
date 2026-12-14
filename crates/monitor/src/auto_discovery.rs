//! Auto-discovery engine for `--auto`: CWD session search, active source
//! detection, symlink canonicalization, and bounded ancestor walk.
//!
//! Strictly read-only: never creates or modifies files under session roots,
//! never opens SQLite databases, and makes no network calls.

use crate::discovery::{
    ChosenSession, DiscoveryError, HistoryEntry, Precedence, SourceChoice,
    antigravity_transcript_path, io_error, list_directories, matches_first_turn,
    normalize_workspace, project_dir_name, read_antigravity_history, session_of_file,
};
use crate::nodes::{discover_nodes, session_dir};
use crate::nodes_antigravity::AntigravityTracker;
use crate::nodes_codex::probe_codex_candidates;
use crate::opencode::{opencode_db_path, probe_opencode_candidates};
use crate::translation::antigravity::{AntigravityContext, is_valid_id};
use crate::translation::{FormatTranslator, SourceKind};
use chrono::{DateTime, TimeDelta, Utc};
use monitor_domain::{AgentId, AgentState, Origin, SessionId, SessionState};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Maximum number of ancestor levels evaluated during the upward directory walk.
const MAX_ANCESTOR_LEVELS: usize = 64;

/// Maximum number of non-empty lines inspected when peeking a Claude transcript's
/// `"cwd"` field for lossy-encoding collision disambiguation.
const CLAUDE_CWD_PEEK_LINES: usize = 64;

/// Maximum fixpoint iterations when traversing nested Antigravity subagents.
const MAX_SUBAGENT_DEPTH_ITERS: usize = 32;

/// A candidate session discovered by auto-detection, along with activity and
/// ancestor metadata used for deterministic ranking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoCandidate {
    pub session: ChosenSession,
    pub active: bool,
    pub effective_mtime: SystemTime,
    pub ancestor_depth: usize,
    pub matched_dir: PathBuf,
}

/// Result of auto-detection: the winning session, its metadata, and the full
/// deterministically ranked list of discovered candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoDetection {
    pub chosen: ChosenSession,
    pub active: bool,
    pub effective_mtime: SystemTime,
    pub ancestor_depth: usize,
    pub matched_dir: PathBuf,
    pub candidates: Vec<AutoCandidate>,
}

/// Roots and search parameters for auto-discovery across all supported sources.
#[derive(Debug, Clone, Copy)]
pub struct AutoDiscoverRequest<'a> {
    pub claude_root: Option<&'a Path>,
    pub antigravity_root: Option<&'a Path>,
    pub opencode_root: Option<&'a Path>,
    pub codex_root: Option<&'a Path>,
    pub source: SourceChoice,
    pub target_dir: &'a Path,
    pub home_dir: Option<&'a Path>,
    pub now: SystemTime,
    pub staleness_interval: Duration,
}

/// Lists all matching candidates for `req`, sorted in deterministic priority order.
/// Returns `Ok(vec![])` when no sessions are found; propagates `PermissionDenied`
/// and fatal IO errors.
pub fn list_candidates(
    req: &AutoDiscoverRequest<'_>,
) -> Result<Vec<AutoCandidate>, DiscoveryError> {
    let ctx = ProbeContext::new(
        req.target_dir,
        req.home_dir,
        req.now,
        req.staleness_interval,
    );
    let (candidates, _) = collect_candidates(
        req.claude_root,
        req.antigravity_root,
        req.opencode_root,
        req.codex_root,
        req.source,
        &ctx,
    )?;
    Ok(candidates)
}

/// Detects the best session matching `req`.
/// Returns `Err(DiscoveryError::NoSession { searched })` if no candidate is
/// found, listing all searched locations.
pub fn detect(req: &AutoDiscoverRequest<'_>) -> Result<AutoDetection, DiscoveryError> {
    let ctx = ProbeContext::new(
        req.target_dir,
        req.home_dir,
        req.now,
        req.staleness_interval,
    );
    let (candidates, searched) = collect_candidates(
        req.claude_root,
        req.antigravity_root,
        req.opencode_root,
        req.codex_root,
        req.source,
        &ctx,
    )?;
    let Some(best) = candidates.first() else {
        return Err(DiscoveryError::NoSession {
            searched: format_searched(&searched),
        });
    };
    Ok(AutoDetection {
        chosen: best.session.clone(),
        active: best.active,
        effective_mtime: best.effective_mtime,
        ancestor_depth: best.ancestor_depth,
        matched_dir: best.matched_dir.clone(),
        candidates,
    })
}

/// Lists all matching candidates across Claude Code and Antigravity CLI roots,
/// sorted in deterministic priority order. Returns `Ok(vec![])` when no
/// sessions are found; propagates `PermissionDenied` and fatal IO errors.
pub fn list_candidates_multi(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<Vec<AutoCandidate>, DiscoveryError> {
    list_candidates(&AutoDiscoverRequest {
        claude_root,
        antigravity_root,
        opencode_root: None,
        codex_root: None,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    })
}

/// Lists all matching candidates across Claude Code, Antigravity CLI, and
/// OpenCode roots, sorted in deterministic priority order.
#[allow(clippy::too_many_arguments)]
pub fn list_candidates_all(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<Vec<AutoCandidate>, DiscoveryError> {
    list_candidates_all_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        None,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    )
}

/// Lists all matching candidates across Claude Code, Antigravity CLI, OpenCode,
/// and Codex CLI roots, sorted in deterministic priority order.
#[allow(clippy::too_many_arguments)]
pub fn list_candidates_all_sources(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<Vec<AutoCandidate>, DiscoveryError> {
    list_candidates(&AutoDiscoverRequest {
        claude_root,
        antigravity_root,
        opencode_root,
        codex_root,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    })
}

/// Detects the best session across Claude Code and Antigravity CLI roots.
/// Returns `Err(DiscoveryError::NoSession { searched })` if no candidate is
/// found, listing all searched locations.
pub fn detect_multi(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<AutoDetection, DiscoveryError> {
    detect(&AutoDiscoverRequest {
        claude_root,
        antigravity_root,
        opencode_root: None,
        codex_root: None,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    })
}

/// Detects the best session across Claude Code, Antigravity CLI, and OpenCode roots.
#[allow(clippy::too_many_arguments)]
pub fn detect_all(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<AutoDetection, DiscoveryError> {
    detect_all_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        None,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    )
}

/// Detects the best session across Claude Code, Antigravity CLI, OpenCode, and Codex CLI roots.
#[allow(clippy::too_many_arguments)]
pub fn detect_all_sources(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<AutoDetection, DiscoveryError> {
    detect(&AutoDiscoverRequest {
        claude_root,
        antigravity_root,
        opencode_root,
        codex_root,
        source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    })
}

/// Detects the best session under an explicit `--root` directory.
/// In `SourceChoice::Auto` mode, inspects whether `root` looks like Claude Code
/// (`projects/`), Antigravity CLI (`brain/` or `history.jsonl`), OpenCode
/// (`opencode.db`), Codex CLI (`sessions/`), or any combination, consistent with
/// [`crate::discovery::resolve_with_root`].
pub fn detect_with_root(
    root: &Path,
    source: SourceChoice,
    target_dir: &Path,
    home_dir: Option<&Path>,
    now: SystemTime,
    staleness_interval: Duration,
) -> Result<AutoDetection, DiscoveryError> {
    let (claude_root, antigravity_root, opencode_root, codex_root, effective_source) = match source
    {
        SourceChoice::Claude => (Some(root), None, None, None, SourceChoice::Claude),
        SourceChoice::Antigravity => (None, Some(root), None, None, SourceChoice::Antigravity),
        SourceChoice::OpenCode => (None, None, Some(root), None, SourceChoice::OpenCode),
        SourceChoice::Codex => (None, None, None, Some(root), SourceChoice::Codex),
        SourceChoice::Auto => {
            let has_claude = root.join("projects").is_dir();
            let has_agy = root.join("brain").is_dir() || root.join("history.jsonl").is_file();
            let has_opencode = opencode_db_path(root).is_file();
            let has_codex = root.join("sessions").is_dir();
            if has_claude || has_agy || has_opencode || has_codex {
                (
                    has_claude.then_some(root),
                    has_agy.then_some(root),
                    has_opencode.then_some(root),
                    has_codex.then_some(root),
                    SourceChoice::Auto,
                )
            } else {
                (Some(root), None, None, None, SourceChoice::Claude)
            }
        }
    };
    detect(&AutoDiscoverRequest {
        claude_root,
        antigravity_root,
        opencode_root,
        codex_root,
        source: effective_source,
        target_dir,
        home_dir,
        now,
        staleness_interval,
    })
}

/// One directory level in the bounded ancestor walk.
#[derive(Debug, Clone)]
struct AncestorLevel {
    depth: usize,
    /// Deduplicated normalized path variants (`[dir, canonicalize(dir), ...]`).
    variants: Vec<String>,
}

/// Shared immutable parameters for one discovery invocation.
struct ProbeContext {
    levels: Vec<AncestorLevel>,
    now: SystemTime,
    now_dt: DateTime<Utc>,
    staleness: Duration,
    staleness_td: TimeDelta,
}

impl ProbeContext {
    fn new(
        target_dir: &Path,
        home_dir: Option<&Path>,
        now: SystemTime,
        staleness: Duration,
    ) -> Self {
        let levels = build_ancestor_levels(target_dir, home_dir);
        let now_dt = DateTime::<Utc>::from(now);
        let staleness_td = TimeDelta::from_std(staleness).unwrap_or(TimeDelta::MAX);
        Self {
            levels,
            now,
            now_dt,
            staleness,
            staleness_td,
        }
    }
}

fn collect_candidates(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    source: SourceChoice,
    ctx: &ProbeContext,
) -> Result<(Vec<AutoCandidate>, Vec<PathBuf>), DiscoveryError> {
    let mut candidates = Vec::new();
    let mut searched = Vec::new();

    if matches!(source, SourceChoice::Auto | SourceChoice::Claude) {
        match claude_root {
            Some(root) => probe_claude(root, ctx, &mut candidates, &mut searched)?,
            None => push_unique_path(&mut searched, PathBuf::from(".claude")),
        }
    }

    if matches!(source, SourceChoice::Auto | SourceChoice::Antigravity) {
        match antigravity_root {
            Some(root) => probe_antigravity(root, ctx, &mut candidates, &mut searched)?,
            None => push_unique_path(&mut searched, PathBuf::from(".gemini/antigravity-cli")),
        }
    }

    if matches!(source, SourceChoice::Auto | SourceChoice::OpenCode) {
        match opencode_root {
            Some(root) => {
                let levels: Vec<(usize, Vec<String>)> = ctx
                    .levels
                    .iter()
                    .map(|l| (l.depth, l.variants.clone()))
                    .collect();
                let (found, db_path) =
                    probe_opencode_candidates(root, &levels, ctx.now, ctx.staleness)?;
                push_unique_path(&mut searched, db_path);
                for c in found {
                    candidates.push(AutoCandidate {
                        session: c.session,
                        active: c.active,
                        effective_mtime: c.effective_mtime,
                        ancestor_depth: c.ancestor_depth,
                        matched_dir: c.matched_dir,
                    });
                }
            }
            None if source == SourceChoice::OpenCode => {
                push_unique_path(
                    &mut searched,
                    PathBuf::from(".local/share/opencode/opencode.db"),
                );
            }
            None => {}
        }
    }

    if matches!(source, SourceChoice::Auto | SourceChoice::Codex) {
        match codex_root {
            Some(root) => {
                let levels: Vec<(usize, Vec<String>)> = ctx
                    .levels
                    .iter()
                    .map(|l| (l.depth, l.variants.clone()))
                    .collect();
                let (found, sessions_dir) =
                    probe_codex_candidates(root, &levels, ctx.now, ctx.staleness)?;
                push_unique_path(&mut searched, sessions_dir);
                for c in found {
                    candidates.push(AutoCandidate {
                        session: c.session,
                        active: c.active,
                        effective_mtime: c.effective_mtime,
                        ancestor_depth: c.ancestor_depth,
                        matched_dir: c.matched_dir,
                    });
                }
            }
            None if source == SourceChoice::Codex => {
                push_unique_path(&mut searched, PathBuf::from(".codex/sessions"));
            }
            None => {}
        }
    }

    candidates.sort_by(compare_candidates);
    Ok((candidates, searched))
}

fn push_unique_path(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

fn format_searched(searched: &[PathBuf]) -> PathBuf {
    match searched {
        [] => PathBuf::from(".claude / .gemini/antigravity-cli"),
        [only] => only.clone(),
        many => PathBuf::from(
            many.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

/// Builds normalized deduplicated path variants for `dir`:
/// `[normalized(dir), normalized(canonicalize(dir))]` plus macOS `/private/`
/// alias when canonicalization verifies it maps to the same directory.
fn dir_variants(dir: &Path) -> Vec<String> {
    let mut variants = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !variants.contains(&s) {
            variants.push(s);
        }
    };
    push_unique(normalize_workspace(&dir.to_string_lossy()));
    if let Ok(canon) = fs::canonicalize(dir) {
        let canon_norm = normalize_workspace(&canon.to_string_lossy());
        push_unique(canon_norm.clone());
        if let Some(rest) = canon_norm.strip_prefix("/private/") {
            let alias = format!("/{rest}");
            if fs::canonicalize(&alias)
                .ok()
                .is_some_and(|c| normalize_workspace(&c.to_string_lossy()) == canon_norm)
            {
                push_unique(alias);
            }
        }
    }
    variants
}

/// Checks whether `dir` contains a `.git` entry (either a directory for normal
/// repositories or a file for worktrees/submodules).
fn has_git_marker(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(".git")).is_ok()
}

/// Builds the bounded list of ancestor levels starting at `target_dir` (`depth = 0`).
///
/// Stop boundaries:
/// - Always evaluates `depth = 0` (even when `target_dir == home_dir` or `/`).
/// - If any evaluated level contains `.git` (file or directory), includes it and
///   stops walking further up.
/// - If `target_dir` is strictly inside `home_dir` (comparing normalized and
///   canonicalized forms), stops strictly below `home_dir`.
/// - Stops at filesystem root `/` and caps at `MAX_ANCESTOR_LEVELS` levels.
fn build_ancestor_levels(target_dir: &Path, home_dir: Option<&Path>) -> Vec<AncestorLevel> {
    let normalized_target = normalize_workspace(&target_dir.to_string_lossy());
    let mut current = PathBuf::from(&normalized_target);

    let home_variants = home_dir.map(dir_variants).unwrap_or_default();
    let target_variants = dir_variants(&current);

    let target_strictly_inside_home = target_variants.iter().any(|t| {
        let tp = Path::new(t);
        home_variants.iter().any(|h| {
            let hp = Path::new(h);
            tp != hp && tp.starts_with(hp)
        })
    });

    let mut levels = Vec::new();
    for depth in 0..MAX_ANCESTOR_LEVELS {
        let variants = if depth == 0 {
            target_variants.clone()
        } else {
            dir_variants(&current)
        };

        if depth > 0 {
            if current == Path::new("/") {
                break;
            }
            if target_strictly_inside_home && reaches_home(&variants, &home_variants) {
                break;
            }
        }

        let stop_after_this = has_git_marker(&current);
        levels.push(AncestorLevel { depth, variants });

        if stop_after_this {
            break;
        }

        match current.parent() {
            Some(parent) if parent != current && !parent.as_os_str().is_empty() => {
                current = parent.to_path_buf();
            }
            _ => break,
        }
    }

    levels
}

/// Returns `true` if any variant equals or is an ancestor of any `home_variants`.
fn reaches_home(variants: &[String], home_variants: &[String]) -> bool {
    variants.iter().any(|v| {
        let vp = Path::new(v);
        home_variants.iter().any(|h| Path::new(h).starts_with(vp))
    })
}

fn is_within_staleness(mtime: SystemTime, now: SystemTime, staleness: Duration) -> bool {
    match now.duration_since(mtime) {
        Ok(elapsed) => elapsed < staleness,
        // Future mtime (clock skew / NFS) is treated as freshly written,
        // matching `monitor_domain::session::session_busy` and `monitor_domain::state::state`.
        Err(_) => true,
    }
}

fn resolved_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// ---------------------------------------------------------------------------
// Claude Code probing
// ---------------------------------------------------------------------------

fn probe_claude(
    claude_root: &Path,
    ctx: &ProbeContext,
    out: &mut Vec<AutoCandidate>,
    searched: &mut Vec<PathBuf>,
) -> Result<(), DiscoveryError> {
    let projects = claude_root.join("projects");
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    for level in &ctx.levels {
        let mut seen_encoded_in_level: HashSet<String> = HashSet::new();
        for variant in &level.variants {
            let encoded = project_dir_name(variant);
            if !seen_encoded_in_level.insert(encoded.clone()) {
                continue;
            }
            let dir = projects.join(&encoded);
            push_unique_path(searched, dir.clone());

            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(io_error(&dir, e)),
            };

            let mut files: Vec<PathBuf> = Vec::new();
            for entry in entries {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(io_error(&dir, e)),
                };
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                    files.push(path);
                }
            }
            files.sort();

            for path in files {
                let meta = match fs::metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(io_error(&path, e)),
                };
                if !meta.is_file() {
                    continue;
                }
                let main_mtime = match meta.modified() {
                    Ok(t) => t,
                    Err(e) => return Err(io_error(&path, e)),
                };

                // Guard against lossy project_dir_name collisions (e.g. proj-demo vs proj_demo).
                if let Some(cwd_norm) = read_claude_cwd(&path)? {
                    if !cwd_matches_level(&cwd_norm, &level.variants) {
                        continue;
                    }
                }

                // Deduplicate by resolved path, keeping the smallest ancestor_depth.
                let canonical = resolved_path(&path);
                if !seen_paths.insert(canonical) {
                    continue;
                }

                let (active, effective_mtime) = evaluate_claude_activity(&path, main_mtime, ctx)?;
                out.push(AutoCandidate {
                    session: ChosenSession {
                        session: session_of_file(&path),
                        path,
                        precedence: Precedence::CurrentDirectory,
                        source: SourceKind::Claude,
                        directory: None,
                    },
                    active,
                    effective_mtime,
                    ancestor_depth: level.depth,
                    matched_dir: PathBuf::from(variant),
                });
            }
        }
    }

    Ok(())
}

/// Peeks up to `CLAUDE_CWD_PEEK_LINES` non-empty lines of a Claude transcript
/// to extract the first non-empty `"cwd"` string, if present.
fn read_claude_cwd(path: &Path) -> Result<Option<String>, DiscoveryError> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(path, e)),
    };
    let reader = BufReader::new(file);
    let mut inspected = 0usize;
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io_error(path, e));
            }
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        inspected += 1;
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if let Some(cwd) = v
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(normalize_workspace(cwd)));
            }
        }
        if inspected >= CLAUDE_CWD_PEEK_LINES {
            break;
        }
    }
    Ok(None)
}

fn cwd_matches_level(cwd_norm: &str, level_variants: &[String]) -> bool {
    if level_variants.iter().any(|v| v == cwd_norm) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(cwd_norm) {
        let canon_norm = normalize_workspace(&canon.to_string_lossy());
        if level_variants.iter().any(|v| v == &canon_norm) {
            return true;
        }
    }
    false
}

/// Computes `(active, effective_mtime)` for a Claude Code session.
///
/// - Inspects the main transcript for open-turn status ONLY when
///   `now - main_mtime < staleness_interval`.
/// - Always checks `<session_dir>/subagents/agent-*.{jsonl,meta.json}` (via
///   `nodes::discover_nodes` + `monitor_domain::state`) so a session whose main
///   transcript is silent while a subagent is actively writing is detected as
///   active with `effective_mtime = max(main_mtime, running_subagent_mtimes)`.
fn evaluate_claude_activity(
    transcript: &Path,
    main_mtime: SystemTime,
    ctx: &ProbeContext,
) -> Result<(bool, SystemTime), DiscoveryError> {
    let mut effective_mtime = main_mtime;
    let mut has_running_subagent = false;

    let sdir = session_dir(transcript);
    let nodes = match discover_nodes(&sdir) {
        Ok(n) => n,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(io_error(&sdir, e)),
    };
    for discovered in nodes {
        if monitor_domain::state(&discovered.node, ctx.now_dt, ctx.staleness_td)
            == AgentState::Running
        {
            has_running_subagent = true;
            if let Some(alive_dt) = discovered
                .node
                .transcript_mtime
                .max(discovered.node.meta_mtime)
            {
                let alive_st = SystemTime::from(alive_dt);
                if alive_st > effective_mtime {
                    effective_mtime = alive_st;
                }
            }
        }
    }

    let main_turn_busy = if is_within_staleness(main_mtime, ctx.now, ctx.staleness) {
        claude_main_turn_busy(transcript, main_mtime, ctx)?
    } else {
        false
    };

    Ok((main_turn_busy || has_running_subagent, effective_mtime))
}

fn claude_main_turn_busy(
    transcript: &Path,
    main_mtime: SystemTime,
    ctx: &ProbeContext,
) -> Result<bool, DiscoveryError> {
    let file = match File::open(transcript) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io_error(transcript, e)),
    };
    let mut translator = FormatTranslator::claude();
    let mut state = SessionState::new(0);
    for line in BufReader::new(file).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io_error(transcript, e));
            }
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (events, _, _) = translator.feed(trimmed);
        for event in &events {
            state.apply(&Origin::Main, event);
        }
    }
    let main_mtime_dt = DateTime::<Utc>::from(main_mtime);
    Ok(state.busy(Some(main_mtime_dt), ctx.now_dt, ctx.staleness_td))
}

// ---------------------------------------------------------------------------
// Antigravity CLI probing
// ---------------------------------------------------------------------------

struct MatchedAgySession {
    depth: usize,
    matched_dir: PathBuf,
    workspace: String,
}

struct PendingFirstTurns {
    matched_dir: PathBuf,
    turns: Vec<(i64, String)>,
}

fn probe_antigravity(
    antigravity_root: &Path,
    ctx: &ProbeContext,
    out: &mut Vec<AutoCandidate>,
    searched: &mut Vec<PathBuf>,
) -> Result<(), DiscoveryError> {
    let brain = antigravity_root.join("brain");
    push_unique_path(searched, brain.clone());

    let history = read_antigravity_history(antigravity_root)?;
    if history.is_empty() {
        return Ok(());
    }

    let variant_to_level = build_variant_index(&ctx.levels);
    let (mut matched_ids, pending_by_level) =
        match_antigravity_history(&history, &variant_to_level);

    if !pending_by_level.is_empty() {
        correlate_pending_first_turns(
            antigravity_root,
            &brain,
            &pending_by_level,
            &mut matched_ids,
        )?;
    }

    // Sort by (depth, id) so deduplication by resolved path always keeps the
    // smallest ancestor_depth deterministically.
    let mut ordered_matches: Vec<(String, MatchedAgySession)> = matched_ids.into_iter().collect();
    ordered_matches
        .sort_by(|(id_a, a), (id_b, b)| a.depth.cmp(&b.depth).then_with(|| id_a.cmp(id_b)));

    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    for (id, matched) in ordered_matches {
        if let Some(candidate) =
            build_antigravity_candidate(antigravity_root, id, matched, ctx, &mut seen_paths)?
        {
            out.push(candidate);
        }
    }

    Ok(())
}

/// Maps each normalized variant across the ancestor chain to its smallest depth.
fn build_variant_index(levels: &[AncestorLevel]) -> HashMap<String, (usize, PathBuf)> {
    let mut variant_to_level = HashMap::new();
    for level in levels {
        for variant in &level.variants {
            variant_to_level
                .entry(variant.clone())
                .or_insert_with(|| (level.depth, PathBuf::from(variant)));
        }
    }
    variant_to_level
}

fn match_antigravity_history(
    history: &[HistoryEntry],
    variant_to_level: &HashMap<String, (usize, PathBuf)>,
) -> (
    HashMap<String, MatchedAgySession>,
    BTreeMap<(usize, String), PendingFirstTurns>,
) {
    let mut matched_ids: HashMap<String, MatchedAgySession> = HashMap::new();
    // Grouped by (depth, workspace) in ascending depth order for 1-turn correlation.
    let mut pending_by_level: BTreeMap<(usize, String), PendingFirstTurns> = BTreeMap::new();

    for entry in history {
        let ws_norm = normalize_workspace(&entry.workspace);
        let Some((depth, matched_dir)) = lookup_variant(&ws_norm, variant_to_level) else {
            continue;
        };
        if let Some(id) = &entry.conversation_id {
            if is_valid_id(id) {
                insert_shallowest(
                    &mut matched_ids,
                    id.clone(),
                    MatchedAgySession {
                        depth,
                        matched_dir,
                        workspace: ws_norm,
                    },
                );
            }
        } else if entry.entry_type.as_deref() != Some("slash_command") {
            if let (Some(ts_ms), Some(display)) = (entry.timestamp_ms, &entry.display) {
                if !display.is_empty() {
                    pending_by_level
                        .entry((depth, ws_norm))
                        .or_insert_with(|| PendingFirstTurns {
                            matched_dir,
                            turns: Vec::new(),
                        })
                        .turns
                        .push((ts_ms, display.clone()));
                }
            }
        }
    }

    (matched_ids, pending_by_level)
}

/// Correlates brand-new 1-turn conversations whose first `history.jsonl` line
/// omitted `conversationId`.
fn correlate_pending_first_turns(
    antigravity_root: &Path,
    brain: &Path,
    pending_by_level: &BTreeMap<(usize, String), PendingFirstTurns>,
    matched_ids: &mut HashMap<String, MatchedAgySession>,
) -> Result<(), DiscoveryError> {
    for dir in list_directories(brain)? {
        let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_valid_id(id) {
            continue;
        }
        let transcript = antigravity_transcript_path(antigravity_root, id);
        for ((depth, ws_norm), pending) in pending_by_level {
            if matched_ids
                .get(id)
                .is_some_and(|existing| existing.depth <= *depth)
            {
                break;
            }
            if matches_first_turn(&transcript, &pending.turns) {
                insert_shallowest(
                    matched_ids,
                    id.to_owned(),
                    MatchedAgySession {
                        depth: *depth,
                        matched_dir: pending.matched_dir.clone(),
                        workspace: ws_norm.clone(),
                    },
                );
                break;
            }
        }
    }
    Ok(())
}

fn build_antigravity_candidate(
    antigravity_root: &Path,
    id: String,
    matched: MatchedAgySession,
    ctx: &ProbeContext,
    seen_paths: &mut HashSet<PathBuf>,
) -> Result<Option<AutoCandidate>, DiscoveryError> {
    let path = antigravity_transcript_path(antigravity_root, &id);
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&path, e)),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let main_mtime = meta.modified().map_err(|e| io_error(&path, e))?;

    let canonical = resolved_path(&path);
    if !seen_paths.insert(canonical) {
        return Ok(None);
    }

    let (active, effective_mtime) = evaluate_antigravity_activity(
        antigravity_root,
        &path,
        &id,
        &matched.workspace,
        main_mtime,
        ctx,
    )?;

    Ok(Some(AutoCandidate {
        session: ChosenSession {
            path,
            session: SessionId::new(id),
            precedence: Precedence::CurrentDirectory,
            source: SourceKind::Antigravity,
            directory: Some(matched.workspace),
        },
        active,
        effective_mtime,
        ancestor_depth: matched.depth,
        matched_dir: matched.matched_dir,
    }))
}

fn lookup_variant(
    ws_norm: &str,
    variant_to_level: &HashMap<String, (usize, PathBuf)>,
) -> Option<(usize, PathBuf)> {
    if let Some((depth, dir)) = variant_to_level.get(ws_norm) {
        return Some((*depth, dir.clone()));
    }
    if let Ok(canon) = fs::canonicalize(ws_norm) {
        let canon_norm = normalize_workspace(&canon.to_string_lossy());
        if let Some((depth, dir)) = variant_to_level.get(&canon_norm) {
            return Some((*depth, dir.clone()));
        }
    }
    None
}

fn insert_shallowest(
    map: &mut HashMap<String, MatchedAgySession>,
    id: String,
    candidate: MatchedAgySession,
) {
    match map.get(&id) {
        Some(existing) if existing.depth <= candidate.depth => {}
        _ => {
            map.insert(id, candidate);
        }
    }
}

/// Computes `(active, effective_mtime)` for an Antigravity CLI session.
///
/// Cold transcripts (`now - main_mtime >= staleness_interval`) cost zero extra
/// reads. Fresh transcripts are inspected with `FormatTranslator::antigravity`,
/// `SessionState` (`session_busy`), and `AntigravityTracker` + referenced
/// sibling child subagent transcripts to compute `effective_mtime` and `active`.
fn evaluate_antigravity_activity(
    antigravity_root: &Path,
    transcript: &Path,
    session_id: &str,
    workspace: &str,
    main_mtime: SystemTime,
    ctx: &ProbeContext,
) -> Result<(bool, SystemTime), DiscoveryError> {
    if !is_within_staleness(main_mtime, ctx.now, ctx.staleness) {
        return Ok((false, main_mtime));
    }

    let mut state = SessionState::new(0);
    let mut tracker = AntigravityTracker::with_session(
        Some(antigravity_root.to_path_buf()),
        Some(SessionId::new(session_id)),
    );
    if !read_antigravity_main_transcript(
        transcript,
        session_id,
        workspace,
        &mut state,
        &mut tracker,
    )? {
        return Ok((false, main_mtime));
    }

    let main_mtime_dt = DateTime::<Utc>::from(main_mtime);
    let main_turn_busy = state.busy(Some(main_mtime_dt), ctx.now_dt, ctx.staleness_td);

    // Reconcile the swarm roster (`members.json`) before traversing children so
    // workers whose `swarm add` tool response errored are still counted as active.
    tracker.poll_swarm_roster();
    poll_antigravity_child_transcripts(&mut tracker, ctx)?;

    let (has_running_subagent, effective_mtime) =
        summarize_running_subagents(&tracker, main_mtime, ctx);
    Ok((main_turn_busy || has_running_subagent, effective_mtime))
}

fn read_antigravity_main_transcript(
    transcript: &Path,
    session_id: &str,
    workspace: &str,
    state: &mut SessionState,
    tracker: &mut AntigravityTracker,
) -> Result<bool, DiscoveryError> {
    let file = match File::open(transcript) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io_error(transcript, e)),
    };
    let mut translator = FormatTranslator::antigravity(AntigravityContext {
        session: Some(SessionId::new(session_id)),
        directory: Some(workspace.to_owned()),
        is_subagent: false,
    });
    for line in BufReader::new(file).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io_error(transcript, e));
            }
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (events, signals, _) = translator.feed(trimmed);
        for event in &events {
            state.apply(&Origin::Main, event);
        }
        if !signals.is_empty() {
            tracker.apply_signals(&Origin::Main, &signals);
        }
    }
    Ok(true)
}

/// Traverses referenced sibling child subagents (bounded fixpoint for nested
/// children) to determine which children are still running.
fn poll_antigravity_child_transcripts(
    tracker: &mut AntigravityTracker,
    ctx: &ProbeContext,
) -> Result<(), DiscoveryError> {
    let mut polled: HashSet<AgentId> = HashSet::new();
    for _ in 0..MAX_SUBAGENT_DEPTH_ITERS {
        let to_read: Vec<_> = tracker
            .discovered()
            .into_iter()
            .filter(|d| !polled.contains(&d.node.id))
            .collect();
        if to_read.is_empty() {
            break;
        }
        for found in to_read {
            let child_id = found.node.id.clone();
            polled.insert(child_id.clone());
            // Only read child transcripts whose mtime is within the staleness window.
            let Some(child_mtime_dt) = found.node.transcript_mtime else {
                continue;
            };
            if !is_within_staleness(SystemTime::from(child_mtime_dt), ctx.now, ctx.staleness) {
                continue;
            }
            feed_antigravity_child_transcript(&found.transcript, child_id, tracker)?;
        }
    }
    Ok(())
}

fn feed_antigravity_child_transcript(
    transcript: &Path,
    child_id: AgentId,
    tracker: &mut AntigravityTracker,
) -> Result<(), DiscoveryError> {
    let child_file = match File::open(transcript) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return Err(io_error(transcript, e));
        }
        Err(_) => return Ok(()),
    };
    let mut child_translator = FormatTranslator::antigravity(AntigravityContext {
        session: Some(SessionId::new(child_id.as_str())),
        directory: None,
        is_subagent: true,
    });
    let origin = Origin::Subagent(child_id);
    for line in BufReader::new(child_file).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io_error(transcript, e));
            }
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (_, signals, _) = child_translator.feed(trimmed);
        if !signals.is_empty() {
            tracker.apply_signals(&origin, &signals);
        }
    }
    Ok(())
}

fn summarize_running_subagents(
    tracker: &AntigravityTracker,
    main_mtime: SystemTime,
    ctx: &ProbeContext,
) -> (bool, SystemTime) {
    let mut effective_mtime = main_mtime;
    let mut has_running_subagent = false;
    for found in tracker.discovered() {
        if monitor_domain::state(&found.node, ctx.now_dt, ctx.staleness_td) == AgentState::Running {
            has_running_subagent = true;
            if let Some(alive_dt) = found.node.transcript_mtime.max(found.node.meta_mtime) {
                let alive_st = SystemTime::from(alive_dt);
                if alive_st > effective_mtime {
                    effective_mtime = alive_st;
                }
            }
        }
    }
    (has_running_subagent, effective_mtime)
}

// ---------------------------------------------------------------------------
// Deterministic ranking
// ---------------------------------------------------------------------------

fn source_rank(source: SourceKind) -> u8 {
    match source {
        SourceKind::Claude => 0,
        SourceKind::Antigravity => 1,
        SourceKind::OpenCode => 2,
        SourceKind::Codex => 3,
    }
}

/// Deterministic candidate comparator:
/// 1. `active`: `true` before `false`
/// 2. `ancestor_depth`: smaller first (`0` before `1`, ...)
/// 3. `effective_mtime`: newer first
/// 4. `source`: `Claude` before `Antigravity` before `OpenCode`
/// 5. `session.path` / `session.session`: lexicographically greater first
fn compare_candidates(a: &AutoCandidate, b: &AutoCandidate) -> Ordering {
    b.active
        .cmp(&a.active)
        .then_with(|| a.ancestor_depth.cmp(&b.ancestor_depth))
        .then_with(|| b.effective_mtime.cmp(&a.effective_mtime))
        .then_with(|| source_rank(a.session.source).cmp(&source_rank(b.session.source)))
        .then_with(|| b.session.path.cmp(&a.session.path))
        .then_with(|| b.session.session.as_str().cmp(a.session.session.as_str()))
}
