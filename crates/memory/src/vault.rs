//! Curated Markdown vault storage with atomic file writes and handoff management.
//!
//! Directory layout under `<vault_root>`:
//! - `_global/{_rules,patterns,tools}`
//! - `projects/<project_id>/{_rules,decisions,gotchas,notes,_handoffs}`

use crate::model::{
    CreateHandoffInput, Handoff, HandoffStatus, Kind, Page, PageMeta, PathHint, Scope, SearchScope,
    WritePageInput, canonical_page_ref, extract_links, normalize_slug, normalize_tags,
    parse_handoff_markdown, parse_markdown, render_handoff_markdown, render_markdown,
    sqlite_page_key,
};
use chrono::{DateTime, SecondsFormat, Utc};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);
static HANDOFF_SEQ: AtomicU64 = AtomicU64::new(1);

/// Lightweight read-only inventory snapshot of a project's memory vault scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectVaultSummary {
    pub project_pages: usize,
    pub global_pages: usize,
    pub pending_handoffs: usize,
}

/// Fingerprint and path metadata for a single `.md` file discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFile {
    pub path: PathBuf,
    pub scope: Scope,
    pub project_id: Option<String>,
    pub kind: Kind,
    pub slug: String,
    pub rel_path: String,
    pub page_key: String,
    pub mtime_ns: i64,
    pub size_bytes: i64,
}

/// Filesystem-backed curated Markdown vault.
#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
}

impl Vault {
    /// Creates a `Vault` anchored at `root`.
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Returns the vault root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ensures the standard `_global/` and `projects/<project_id>/` directory layout exists.
    pub fn ensure_layout(&self, project_id: &str) -> io::Result<()> {
        validate_project_id(project_id)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

        let global_root = self.global_root();
        for dir in Kind::valid_dirs_for_scope(Scope::Global) {
            fs::create_dir_all(global_root.join(dir))?;
        }

        let proj_root = self.project_root(project_id);
        for dir in Kind::valid_dirs_for_scope(Scope::Project) {
            fs::create_dir_all(proj_root.join(dir))?;
        }
        fs::create_dir_all(proj_root.join("_handoffs"))?;
        Ok(())
    }

    /// Computes the disk path for a page, validating scope/kind/slug invariants.
    pub fn page_path(
        &self,
        scope: Scope,
        project_id: Option<&str>,
        kind: Kind,
        slug: &str,
    ) -> Result<PathBuf, String> {
        kind.validate_for_scope(scope)?;
        let clean_slug = normalize_slug(slug)?;
        let rel = format!("{}/{clean_slug}.md", kind.dir_name());
        match scope {
            Scope::Global => Ok(self.global_root().join(rel)),
            Scope::Project => {
                let pid = project_id
                    .ok_or_else(|| "project_id is required for project-scoped pages".to_owned())?;
                validate_project_id(pid)?;
                Ok(self.project_root(pid).join(rel))
            }
        }
    }

    /// Writes (creates or updates) a curated Markdown page atomically on disk.
    pub fn write_page(&self, project_id: &str, input: WritePageInput) -> Result<Page, String> {
        validate_project_id(project_id)?;
        input.kind.validate_for_scope(input.scope)?;
        let slug = normalize_slug(&input.slug)?;

        let title = input.title.trim().to_owned();
        if title.is_empty() {
            return Err("page title must not be empty".to_owned());
        }

        let summary = if input.summary.trim().is_empty() {
            let fallback = input.body.trim();
            if fallback.is_empty() {
                return Err("page summary must not be empty".to_owned());
            }
            crate::model::truncate_chars(fallback, crate::model::EXCERPT_L0_MAX_CHARS)
        } else {
            crate::model::truncate_chars(&input.summary, crate::model::EXCERPT_L0_MAX_CHARS)
        };

        let rel_path = format!("{}/{slug}.md", input.kind.dir_name());
        let page_ref = canonical_page_ref(input.scope, &rel_path);
        let page_project_id = match input.scope {
            Scope::Project => Some(project_id.to_owned()),
            Scope::Global => None,
        };
        let tags = normalize_tags(&input.tags);
        let links = extract_links(&input.body, &input.links);
        let updated_at = current_utc_ymd();
        let expires_at = input
            .expires_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let page = Page {
            meta: PageMeta {
                scope: input.scope,
                project_id: page_project_id,
                kind: input.kind,
                slug,
                rel_path: rel_path.clone(),
                page_ref,
                title,
                summary,
                tags,
                links,
                updated_at,
                expires_at,
                pinned: input.pinned,
            },
            body: input.body.trim_matches('\n').to_owned(),
        };

        let target = match input.scope {
            Scope::Global => self.global_root().join(&rel_path),
            Scope::Project => self.project_root(project_id).join(&rel_path),
        };
        let markdown = render_markdown(&page);
        atomic_write(&target, markdown.as_bytes())
            .map_err(|e| format!("failed to write page '{}': {e}", page.meta.page_ref))?;
        Ok(page)
    }

    /// Reads a page by reference (`project:<rel>`, `global:<rel>`, or bare `<rel>`
    /// which checks the active project first and then global).
    pub fn read_page(&self, project_id: &str, page_ref: &str) -> Result<Page, String> {
        validate_project_id(project_id)?;
        let (scope, rel_path, full_path) = self.resolve_existing_ref(project_id, page_ref)?;
        self.parse_page_file(
            &full_path,
            scope,
            if scope == Scope::Project {
                Some(project_id)
            } else {
                None
            },
            &rel_path,
        )
    }

    /// Deletes a page by reference. Returns `Ok(true)` if removed or `Ok(false)` if absent.
    pub fn delete_page(&self, project_id: &str, page_ref: &str) -> Result<bool, String> {
        validate_project_id(project_id)?;
        match self.resolve_existing_ref(project_id, page_ref) {
            Ok((_, _, full_path)) => {
                fs::remove_file(&full_path)
                    .map_err(|e| format!("failed to delete '{}': {e}", full_path.display()))?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    /// Lists all pages matching `scope_filter`, sorted deterministically by `page_ref`.
    pub fn list_pages(
        &self,
        project_id: &str,
        scope_filter: SearchScope,
    ) -> Result<Vec<Page>, String> {
        Ok(self
            .list_pages_with_sizes(project_id, scope_filter)?
            .into_iter()
            .map(|(page, _)| page)
            .collect())
    }

    /// Lists all pages matching `scope_filter` along with their on-disk byte size.
    pub fn list_pages_with_sizes(
        &self,
        project_id: &str,
        scope_filter: SearchScope,
    ) -> Result<Vec<(Page, usize)>, String> {
        validate_project_id(project_id)?;
        let files = self
            .scan_disk_files(project_id)
            .map_err(|e| format!("failed to scan vault: {e}"))?;

        let mut pages = Vec::new();
        for file in files {
            let keep = match scope_filter {
                SearchScope::All => true,
                SearchScope::Project => file.scope == Scope::Project,
                SearchScope::Global => file.scope == Scope::Global,
            };
            if !keep {
                continue;
            }
            let page = self.parse_disk_file(&file)?;
            pages.push((page, file.size_bytes.max(0) as usize));
        }

        pages.sort_by(|a, b| a.0.meta.page_ref.cmp(&b.0.meta.page_ref));
        Ok(pages)
    }

    /// Lists all project identifiers present under `<vault>/projects/`.
    pub fn list_projects(&self) -> Result<Vec<String>, String> {
        let projects_root = self.root.join("projects");
        if !projects_root.is_dir() {
            return Ok(Vec::new());
        }
        let mut projects = Vec::new();
        let entries = fs::read_dir(&projects_root)
            .map_err(|e| format!("failed to read projects directory: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(pid) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if pid.starts_with('.') || validate_project_id(pid).is_err() {
                continue;
            }
            projects.push(pid.to_owned());
        }
        projects.sort();
        Ok(projects)
    }

    /// Lists every page across `_global/` and all projects along with its on-disk byte size.
    pub fn list_all_pages_with_sizes(&self) -> Result<Vec<(Page, usize)>, String> {
        let files = self
            .scan_all_disk_files()
            .map_err(|e| format!("failed to scan vault: {e}"))?;
        let mut pages = Vec::with_capacity(files.len());
        for file in files {
            let page = self.parse_disk_file(&file)?;
            pages.push((page, file.size_bytes.max(0) as usize));
        }
        pages.sort_by(|a, b| {
            a.0.meta
                .project_id
                .cmp(&b.0.meta.project_id)
                .then_with(|| a.0.meta.page_ref.cmp(&b.0.meta.page_ref))
        });
        Ok(pages)
    }

    /// Returns `true` if the target page already exists on disk.
    pub fn page_exists(&self, project_id: &str, scope: Scope, kind: Kind, slug: &str) -> bool {
        let Ok(path) = self.page_path(
            scope,
            if scope == Scope::Project {
                Some(project_id)
            } else {
                None
            },
            kind,
            slug,
        ) else {
            return false;
        };
        path.is_file()
    }

    /// Creates a new pending handoff under `projects/<project_id>/_handoffs/<id>.md`.
    pub fn create_handoff(
        &self,
        project_id: &str,
        input: CreateHandoffInput,
    ) -> Result<Handoff, String> {
        validate_project_id(project_id)?;
        let title = input.title.trim().to_owned();
        if title.is_empty() {
            return Err("handoff title must not be empty".to_owned());
        }
        let summary = input.summary.trim().to_owned();
        if summary.is_empty() {
            return Err("handoff summary must not be empty".to_owned());
        }

        let dir = self.handoffs_dir(project_id);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create handoffs directory: {e}"))?;

        let now = current_utc();
        let ts = now.to_rfc3339_opts(SecondsFormat::Secs, true);
        let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();

        let id = loop {
            let seq = HANDOFF_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("{stamp}-{seq:04}");
            if !dir.join(format!("{candidate}.md")).exists() {
                break candidate;
            }
        };

        let next_steps = input
            .next_steps
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let files = input
            .files
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let from_agent = input
            .from_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let handoff = Handoff {
            id: id.clone(),
            status: HandoffStatus::Pending,
            title,
            summary,
            next_steps,
            files,
            from_agent,
            created_at: ts.clone(),
            updated_at: ts,
        };

        let target = dir.join(format!("{id}.md"));
        let rendered = render_handoff_markdown(&handoff);
        atomic_write(&target, rendered.as_bytes())
            .map_err(|e| format!("failed to write handoff '{id}': {e}"))?;
        Ok(handoff)
    }

    /// Marks the specified handoff (or latest pending handoff when `id` is `None`) as `accepted`.
    pub fn accept_handoff(&self, project_id: &str, id: Option<&str>) -> Result<Handoff, String> {
        self.transition_handoff(project_id, id, HandoffStatus::Accepted)
    }

    /// Marks the specified handoff (or latest pending handoff when `id` is `None`) as `cancelled`.
    pub fn cancel_handoff(&self, project_id: &str, id: Option<&str>) -> Result<Handoff, String> {
        self.transition_handoff(project_id, id, HandoffStatus::Cancelled)
    }

    /// Lists handoffs for `project_id`, newest first.
    ///
    /// When `include_closed` is `false`, returns only `Pending` handoffs.
    pub fn list_handoffs(
        &self,
        project_id: &str,
        include_closed: bool,
    ) -> Result<Vec<Handoff>, String> {
        validate_project_id(project_id)?;
        let dir = self.handoffs_dir(project_id);
        if !dir.exists() {
            return Ok(Vec::new());
        }

        let mut handoffs = Vec::new();
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("failed to read handoffs directory: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_markdown_file(&path) {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("handoff");
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read handoff '{}': {e}", path.display()))?;
            let fallback_ts = file_mtime_rfc3339(&path).unwrap_or_else(current_utc_rfc3339);
            let h = parse_handoff_markdown(&content, stem, &fallback_ts)?;
            if include_closed || h.status == HandoffStatus::Pending {
                handoffs.push(h);
            }
        }

        handoffs.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(handoffs)
    }

    /// Returns a fast, strictly read-only summary of curated pages and pending
    /// handoffs for `project_id` (+ `_global`). Never creates directories or
    /// writes any files on disk.
    pub fn project_summary(&self, project_id: &str) -> ProjectVaultSummary {
        if !self.root.is_dir() || validate_project_id(project_id).is_err() {
            return ProjectVaultSummary::default();
        }
        let mut summary = ProjectVaultSummary::default();
        if let Ok(files) = self.scan_disk_files(project_id) {
            for file in files {
                match file.scope {
                    Scope::Project => summary.project_pages += 1,
                    Scope::Global => summary.global_pages += 1,
                }
            }
        }
        if let Ok(pending) = self.list_handoffs(project_id, false) {
            summary.pending_handoffs = pending.len();
        }
        summary
    }

    /// Scans `_global/` and `projects/<project_id>/` (excluding `_handoffs/`)
    /// and returns `(mtime_ns, size_bytes)` fingerprints for incremental SQLite sync.
    pub fn scan_disk_files(&self, project_id: &str) -> io::Result<Vec<DiskFile>> {
        validate_project_id(project_id)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

        let mut out = Vec::new();
        let global_root = self.global_root();
        if global_root.is_dir() {
            scan_scope_root(&global_root, Scope::Global, None, &mut out)?;
        }
        let proj_root = self.project_root(project_id);
        if proj_root.is_dir() {
            scan_scope_root(&proj_root, Scope::Project, Some(project_id), &mut out)?;
        }
        out.sort_by(|a, b| a.page_key.cmp(&b.page_key));
        Ok(out)
    }

    /// Scans `_global/` and every project under `projects/` (excluding `_handoffs/`).
    pub fn scan_all_disk_files(&self) -> io::Result<Vec<DiskFile>> {
        let mut out = Vec::new();
        let global_root = self.global_root();
        if global_root.is_dir() {
            scan_scope_root(&global_root, Scope::Global, None, &mut out)?;
        }
        let projects_root = self.root.join("projects");
        if projects_root.is_dir() {
            for entry in fs::read_dir(&projects_root)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(pid) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if pid.starts_with('.') || validate_project_id(pid).is_err() {
                    continue;
                }
                scan_scope_root(&path, Scope::Project, Some(pid), &mut out)?;
            }
        }
        out.sort_by(|a, b| a.page_key.cmp(&b.page_key));
        Ok(out)
    }

    /// Parses a `DiskFile` from disk into a `Page`.
    pub fn parse_disk_file(&self, file: &DiskFile) -> Result<Page, String> {
        let content = fs::read_to_string(&file.path)
            .map_err(|e| format!("failed to read '{}': {e}", file.path.display()))?;
        let fallback_updated = mtime_ns_to_ymd(file.mtime_ns);
        parse_markdown(
            &content,
            PathHint {
                scope: file.scope,
                project_id: file.project_id.as_deref(),
                kind: file.kind,
                slug: &file.slug,
                rel_path: &file.rel_path,
                fallback_updated_at: &fallback_updated,
            },
        )
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn global_root(&self) -> PathBuf {
        self.root.join("_global")
    }

    fn project_root(&self, project_id: &str) -> PathBuf {
        self.root.join("projects").join(project_id)
    }

    fn handoffs_dir(&self, project_id: &str) -> PathBuf {
        self.project_root(project_id).join("_handoffs")
    }

    fn transition_handoff(
        &self,
        project_id: &str,
        id: Option<&str>,
        new_status: HandoffStatus,
    ) -> Result<Handoff, String> {
        validate_project_id(project_id)?;
        let mut target_handoff =
            if let Some(explicit_id) = id.map(str::trim).filter(|s| !s.is_empty()) {
                validate_handoff_id(explicit_id)?;
                let path = self
                    .handoffs_dir(project_id)
                    .join(format!("{explicit_id}.md"));
                if !path.is_file() {
                    return Err(format!("handoff '{explicit_id}' not found"));
                }
                let content = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read handoff '{explicit_id}': {e}"))?;
                let fallback_ts = file_mtime_rfc3339(&path).unwrap_or_else(current_utc_rfc3339);
                parse_handoff_markdown(&content, explicit_id, &fallback_ts)?
            } else {
                let pending = self.list_handoffs(project_id, false)?;
                pending
                    .into_iter()
                    .next()
                    .ok_or_else(|| "no pending handoff found for this project".to_owned())?
            };

        target_handoff.status = new_status;
        target_handoff.updated_at = current_utc_rfc3339();

        let path = self
            .handoffs_dir(project_id)
            .join(format!("{}.md", target_handoff.id));
        let rendered = render_handoff_markdown(&target_handoff);
        atomic_write(&path, rendered.as_bytes())
            .map_err(|e| format!("failed to update handoff '{}': {e}", target_handoff.id))?;
        Ok(target_handoff)
    }

    fn resolve_existing_ref(
        &self,
        project_id: &str,
        raw_ref: &str,
    ) -> Result<(Scope, String, PathBuf), String> {
        let trimmed = raw_ref.trim();
        if trimmed.is_empty() {
            return Err("page reference must not be empty".to_owned());
        }

        let (explicit_scope, rel_raw) = if let Some(rest) = trimmed.strip_prefix("project:") {
            (Some(Scope::Project), rest)
        } else if let Some(rest) = trimmed.strip_prefix("global:") {
            (Some(Scope::Global), rest)
        } else {
            (None, trimmed)
        };

        let rel = normalize_rel_path(rel_raw)?;

        match explicit_scope {
            Some(Scope::Project) => {
                let p = self.project_root(project_id).join(&rel);
                if p.is_file() {
                    Ok((Scope::Project, rel, p))
                } else {
                    Err(format!("page 'project:{rel}' not found"))
                }
            }
            Some(Scope::Global) => {
                let p = self.global_root().join(&rel);
                if p.is_file() {
                    Ok((Scope::Global, rel, p))
                } else {
                    Err(format!("page 'global:{rel}' not found"))
                }
            }
            None => {
                let proj_path = self.project_root(project_id).join(&rel);
                if proj_path.is_file() {
                    return Ok((Scope::Project, rel, proj_path));
                }
                let global_path = self.global_root().join(&rel);
                if global_path.is_file() {
                    return Ok((Scope::Global, rel, global_path));
                }
                Err(format!("page '{rel}' not found in project or global scope"))
            }
        }
    }

    fn parse_page_file(
        &self,
        full_path: &Path,
        scope: Scope,
        project_id: Option<&str>,
        rel_path: &str,
    ) -> Result<Page, String> {
        let content = fs::read_to_string(full_path)
            .map_err(|e| format!("failed to read '{}': {e}", full_path.display()))?;
        let (kind, slug) = infer_kind_and_slug(scope, rel_path);
        let fallback_updated = file_mtime_ymd(full_path).unwrap_or_else(current_utc_ymd);
        parse_markdown(
            &content,
            PathHint {
                scope,
                project_id,
                kind,
                slug: &slug,
                rel_path,
                fallback_updated_at: &fallback_updated,
            },
        )
    }
}

/// Atomically writes `content` to `path` by writing a unique sibling temp file
/// in the same directory and renaming it into place.
pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target path has no parent"))?;
    fs::create_dir_all(parent)?;

    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".tmp.{pid}.{seq}.{file_name}"));

    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(content)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn current_utc() -> DateTime<Utc> {
    DateTime::<Utc>::from(SystemTime::now())
}

pub(crate) fn current_utc_ymd() -> String {
    current_utc().format("%Y-%m-%d").to_string()
}

pub(crate) fn current_utc_rfc3339() -> String {
    current_utc().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn validate_project_id(project_id: &str) -> Result<(), String> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return Err(format!("invalid project_id '{project_id}'"));
    }
    Ok(())
}

fn validate_handoff_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(format!("invalid handoff id '{id}'"));
    }
    Ok(())
}

fn normalize_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!(
            "invalid page path '{raw}': traversal and absolute paths are not allowed"
        ));
    }
    if trimmed.ends_with(".md") {
        Ok(trimmed.to_owned())
    } else {
        Ok(format!("{trimmed}.md"))
    }
}

fn infer_kind_and_slug(scope: Scope, rel_path: &str) -> (Kind, String) {
    let first_dir = rel_path.split('/').next().unwrap_or("");
    let default_kind = match scope {
        Scope::Project => Kind::Note,
        Scope::Global => Kind::Pattern,
    };
    let kind = Kind::from_dir_name(first_dir)
        .filter(|k| k.validate_for_scope(scope).is_ok())
        .unwrap_or(default_kind);
    let stem = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("untitled")
        .to_owned();
    (kind, stem)
}

fn scan_scope_root(
    scope_root: &Path,
    scope: Scope,
    project_id: Option<&str>,
    out: &mut Vec<DiskFile>,
) -> io::Result<()> {
    scan_dir_recursive(scope_root, scope_root, scope, project_id, out)
}

fn scan_dir_recursive(
    scope_root: &Path,
    current_dir: &Path,
    scope: Scope,
    project_id: Option<&str>,
    out: &mut Vec<DiskFile>,
) -> io::Result<()> {
    for entry in fs::read_dir(current_dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if name == "_handoffs" || name == "_checkpoints" {
                continue;
            }
            scan_dir_recursive(scope_root, &path, scope, project_id, out)?;
        } else if is_markdown_file(&path) {
            let Ok(rel) = path.strip_prefix(scope_root) else {
                continue;
            };
            let rel_path = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if rel_path.is_empty() {
                continue;
            }
            let meta = fs::metadata(&path)?;
            let mtime_ns = metadata_mtime_ns(&meta);
            let size_bytes = meta.len() as i64;
            let (kind, slug) = infer_kind_and_slug(scope, &rel_path);
            let page_key = sqlite_page_key(scope, project_id, &rel_path);
            out.push(DiskFile {
                path,
                scope,
                project_id: project_id.map(str::to_owned),
                kind,
                slug,
                rel_path,
                page_key,
                mtime_ns,
                size_bytes,
            });
        }
    }
    Ok(())
}

fn is_markdown_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    !name.starts_with('.') && path.is_file() && name.ends_with(".md")
}

fn metadata_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn file_mtime_ymd(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dt = DateTime::<Utc>::from(modified);
    Some(dt.format("%Y-%m-%d").to_string())
}

fn file_mtime_rfc3339(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dt = DateTime::<Utc>::from(modified);
    Some(dt.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn mtime_ns_to_ymd(mtime_ns: i64) -> String {
    if mtime_ns <= 0 {
        return current_utc_ymd();
    }
    let secs = mtime_ns / 1_000_000_000;
    let nanos = (mtime_ns % 1_000_000_000) as u32;
    DateTime::<Utc>::from_timestamp(secs, nanos)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(current_utc_ymd)
}
