//! Pure domain types, Markdown/YAML frontmatter serialization & parsing,
//! link extraction, L0/L1 excerpting, handoff formatting, and Reciprocal Rank
//! Fusion (RRF) for the agent memory vault.
//!
//! This module performs no filesystem I/O and reads no system clocks.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Maximum character length for L0 compact summaries.
pub const EXCERPT_L0_MAX_CHARS: usize = 256;

/// Maximum character length for L1 expanded summaries.
pub const EXCERPT_L1_MAX_CHARS: usize = 500;

/// Standard Reciprocal Rank Fusion constant.
pub const RRF_K: f64 = 60.0;

/// Score multiplier applied to pages belonging to the active project.
pub const PROJECT_SCOPE_BOOST: f64 = 1.5;

/// Exponential decay rate per day (`ln(2) / 0.01 ≈ 69.3` days half-life) for
/// unreinforced, non-pinned, non-rule pages.
pub const DEFAULT_DECAY_LAMBDA: f64 = 0.01;

/// Retention threshold below which a non-pinned, non-rule page is flagged as a
/// cold/stale candidate during `memory prune`.
pub const STALE_RETENTION_THRESHOLD: f64 = 0.35;

/// Storage scope for a memory page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Project,
    Global,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "project" => Ok(Self::Project),
            "global" => Ok(Self::Global),
            other => Err(format!(
                "invalid scope '{other}'; expected 'project' or 'global'"
            )),
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Scope filter used when searching or listing pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchScope {
    #[default]
    All,
    Project,
    Global,
}

impl SearchScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Project => "project",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "project" => Ok(Self::Project),
            "global" => Ok(Self::Global),
            other => Err(format!(
                "invalid search scope '{other}'; expected 'all', 'project', or 'global'"
            )),
        }
    }
}

impl fmt::Display for SearchScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Page category within a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rule,
    Decision,
    Gotcha,
    Note,
    Pattern,
    Tool,
}

impl Kind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Decision => "decision",
            Self::Gotcha => "gotcha",
            Self::Note => "note",
            Self::Pattern => "pattern",
            Self::Tool => "tool",
        }
    }

    /// Subdirectory name inside a scope root.
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Rule => "_rules",
            Self::Decision => "decisions",
            Self::Gotcha => "gotchas",
            Self::Note => "notes",
            Self::Pattern => "patterns",
            Self::Tool => "tools",
        }
    }

    /// Parses a canonical kind name.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rule" => Ok(Self::Rule),
            "decision" => Ok(Self::Decision),
            "gotcha" => Ok(Self::Gotcha),
            "note" => Ok(Self::Note),
            "pattern" => Ok(Self::Pattern),
            "tool" => Ok(Self::Tool),
            other => Err(format!(
                "invalid kind '{other}'; valid kinds: rule, decision, gotcha, note (project); rule, pattern, tool (global)"
            )),
        }
    }

    /// Maps a vault subdirectory name back to a `Kind`.
    pub fn from_dir_name(dir: &str) -> Option<Self> {
        match dir {
            "_rules" => Some(Self::Rule),
            "decisions" => Some(Self::Decision),
            "gotchas" => Some(Self::Gotcha),
            "notes" => Some(Self::Note),
            "patterns" => Some(Self::Pattern),
            "tools" => Some(Self::Tool),
            _ => None,
        }
    }

    /// Validates that this kind is allowed inside `scope`.
    pub fn validate_for_scope(self, scope: Scope) -> Result<(), String> {
        let ok = match scope {
            Scope::Project => matches!(
                self,
                Self::Rule | Self::Decision | Self::Gotcha | Self::Note
            ),
            Scope::Global => matches!(self, Self::Rule | Self::Pattern | Self::Tool),
        };
        if ok {
            Ok(())
        } else {
            let valid = match scope {
                Scope::Project => "rule, decision, gotcha, note",
                Scope::Global => "rule, pattern, tool",
            };
            Err(format!(
                "kind '{}' is not valid for scope '{}'; valid kinds for {} scope: {valid}",
                self.as_str(),
                scope.as_str(),
                scope.as_str()
            ))
        }
    }

    /// All valid subdirectory names for `scope`.
    pub const fn valid_dirs_for_scope(scope: Scope) -> &'static [&'static str] {
        match scope {
            Scope::Project => &["_rules", "decisions", "gotchas", "notes"],
            Scope::Global => &["_rules", "patterns", "tools"],
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalizes a page slug to lowercase ASCII alphanumeric + `-`.
///
/// Rejects path traversal (`..`, `/`, `\`) and empty results.
pub fn normalize_slug(raw: &str) -> Result<String, String> {
    if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
        return Err(format!(
            "invalid slug '{raw}': path separators and '..' are not allowed"
        ));
    }

    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }

    if out.is_empty() {
        return Err(format!(
            "invalid slug '{raw}': must contain at least one ASCII alphanumeric character"
        ));
    }
    if out.len() > 128 {
        return Err(format!(
            "invalid slug '{raw}': exceeds maximum length of 128 characters"
        ));
    }
    Ok(out)
}

/// Normalizes a tag list: trims, lowercases, drops empty entries, deduplicates preserving order.
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(tags.len());
    for raw in tags {
        let normalized = raw.trim().to_ascii_lowercase();
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Builds a user-facing canonical page reference (`project:<rel>` or `global:<rel>`).
pub fn canonical_page_ref(scope: Scope, rel_path: &str) -> String {
    format!("{}:{}", scope.as_str(), rel_path)
}

/// Builds a globally unique SQLite primary key that isolates projects from one another.
pub fn sqlite_page_key(scope: Scope, project_id: Option<&str>, rel_path: &str) -> String {
    match scope {
        Scope::Global => format!("global:{rel_path}"),
        Scope::Project => {
            let pid = project_id.unwrap_or("default");
            format!("project:{pid}:{rel_path}")
        }
    }
}

/// Metadata associated with a curated Markdown memory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMeta {
    pub scope: Scope,
    pub project_id: Option<String>,
    pub kind: Kind,
    pub slug: String,
    pub rel_path: String,
    pub page_ref: String,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub updated_at: String,
    pub expires_at: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

/// Full curated memory page including metadata and Markdown body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    #[serde(flatten)]
    pub meta: PageMeta,
    pub body: String,
}

impl Page {
    /// Returns the globally unique SQLite key for this page.
    pub fn sqlite_key(&self) -> String {
        sqlite_page_key(
            self.meta.scope,
            self.meta.project_id.as_deref(),
            &self.meta.rel_path,
        )
    }
}

/// Input payload for creating or updating a memory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritePageInput {
    #[serde(default)]
    pub scope: Scope,
    pub kind: Kind,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

/// Path-derived fallback metadata supplied when parsing a Markdown file from disk.
#[derive(Debug, Clone, Copy)]
pub struct PathHint<'a> {
    pub scope: Scope,
    pub project_id: Option<&'a str>,
    pub kind: Kind,
    pub slug: &'a str,
    pub rel_path: &'a str,
    pub fallback_updated_at: &'a str,
}

/// Renders a `Page` into deterministic Markdown with YAML frontmatter.
pub fn render_markdown(page: &Page) -> String {
    let mut out = String::with_capacity(page.body.len() + 256);
    out.push_str("---\n");
    out.push_str(&format!(
        "title: {}\n",
        format_yaml_scalar(&page.meta.title)
    ));
    out.push_str(&format!("kind: {}\n", page.meta.kind.as_str()));
    out.push_str(&format!("scope: {}\n", page.meta.scope.as_str()));
    out.push_str(&format!(
        "summary: {}\n",
        format_yaml_scalar(&page.meta.summary)
    ));
    out.push_str(&format!("tags: {}\n", format_yaml_list(&page.meta.tags)));
    if !page.meta.links.is_empty() {
        out.push_str(&format!("links: {}\n", format_yaml_list(&page.meta.links)));
    }
    out.push_str(&format!(
        "updated_at: {}\n",
        format_yaml_scalar(&page.meta.updated_at)
    ));
    if let Some(exp) = page
        .meta
        .expires_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("expires_at: {}\n", format_yaml_scalar(exp)));
    }
    if page.meta.pinned {
        out.push_str("pinned: true\n");
    }
    out.push_str("---\n\n");

    let body = page.body.trim_matches('\n');
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    out
}

/// Parses a Markdown document (with optional or partial YAML frontmatter) into a `Page`.
///
/// Handles manually edited `.md` files gracefully by deriving missing fields
/// from headings, prose paragraphs, and `path_hint`.
pub fn parse_markdown(content: &str, hint: PathHint<'_>) -> Result<Page, String> {
    let normalized = normalize_newlines(content);
    let (fm_text, body_raw) = split_frontmatter(&normalized);
    let fields = fm_text.map(parse_frontmatter_map).unwrap_or_default();

    let scope = hint.scope;
    let project_id = match scope {
        Scope::Project => hint.project_id.map(str::to_owned),
        Scope::Global => None,
    };
    let kind = fields
        .get("kind")
        .and_then(FmValue::as_scalar)
        .and_then(|s| Kind::parse(s).ok())
        .filter(|k| k.validate_for_scope(scope).is_ok())
        .unwrap_or(hint.kind);

    let body = body_raw.trim_matches('\n').to_owned();

    let title = fields
        .get("title")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| first_markdown_heading(&body))
        .unwrap_or_else(|| humanize_slug(hint.slug));

    let summary = fields
        .get("summary")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, EXCERPT_L0_MAX_CHARS))
        .or_else(|| first_prose_paragraph(&body).map(|p| truncate_chars(&p, EXCERPT_L0_MAX_CHARS)))
        .unwrap_or_else(|| truncate_chars(&title, EXCERPT_L0_MAX_CHARS));

    let tags = fields
        .get("tags")
        .map(FmValue::as_list)
        .map(|v| normalize_tags(&v))
        .unwrap_or_default();

    let fm_links = fields
        .get("links")
        .map(FmValue::as_list)
        .unwrap_or_default();
    let links = extract_links(&body, &fm_links);

    let updated_at = fields
        .get("updated_at")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(hint.fallback_updated_at)
        .to_owned();

    let expires_at = fields
        .get("expires_at")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null") && *s != "~")
        .map(str::to_owned);

    let pinned = fields
        .get("pinned")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "yes" | "1"));

    let rel_path = hint.rel_path.to_owned();
    let page_ref = canonical_page_ref(scope, &rel_path);

    Ok(Page {
        meta: PageMeta {
            scope,
            project_id,
            kind,
            slug: hint.slug.to_owned(),
            rel_path,
            page_ref,
            title,
            summary,
            tags,
            links,
            updated_at,
            expires_at,
            pinned,
        },
        body,
    })
}

/// Extracts `[[wiki]]` links and local `.md` Markdown links from `body`,
/// combined with `frontmatter_links` and deduplicated in first-seen order.
pub fn extract_links(body: &str, frontmatter_links: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    let mut push_clean = |raw: &str| {
        let trimmed = raw.trim();
        let trimmed = trimmed.split('#').next().unwrap_or("").trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    };

    for link in frontmatter_links {
        push_clean(link);
    }

    let mut in_fence = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        // Extract [[target]] or [[target|alias]].
        let bytes = line.as_bytes();
        let mut i = 0;
        while i + 1 < bytes.len() {
            if bytes[i] == b'[' && bytes[i + 1] == b'[' {
                if let Some(rel_end) = line[i + 2..].find("]]") {
                    let inner = &line[i + 2..i + 2 + rel_end];
                    let target = inner.split('|').next().unwrap_or("").trim();
                    push_clean(target);
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
            i += 1;
        }

        // Extract [label](target.md) local markdown links.
        let mut j = 0;
        while j < bytes.len() {
            if bytes[j] == b']' && j + 1 < bytes.len() && bytes[j + 1] == b'(' {
                // Skip image syntax ![alt](...) if preceded by '!'.
                if let Some(rel_close) = line[j + 2..].find(')') {
                    let raw_target = line[j + 2..j + 2 + rel_close].trim();
                    // Strip optional markdown link title: path.md "title"
                    let target = raw_target.split_whitespace().next().unwrap_or("");
                    let target = target.trim_matches(|c| c == '<' || c == '>');
                    if is_local_markdown_link(target) {
                        let clean = target.strip_prefix("./").unwrap_or(target);
                        push_clean(clean);
                    }
                    j = j + 2 + rel_close + 1;
                    continue;
                }
            }
            j += 1;
        }
    }

    out
}

fn is_local_markdown_link(target: &str) -> bool {
    if target.is_empty()
        || target.starts_with('#')
        || target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
        || target.starts_with("file://")
    {
        return false;
    }
    let path_part = target.split('#').next().unwrap_or("");
    path_part.ends_with(".md")
        || path_part.starts_with("project:")
        || path_part.starts_with("global:")
}

/// Compact L0 excerpt (<= 256 chars) suitable for dense indexes and search snippets.
pub fn excerpt_l0(page: &Page) -> String {
    let source = if !page.meta.summary.trim().is_empty() {
        page.meta.summary.as_str()
    } else {
        page.body.as_str()
    };
    truncate_chars(source, EXCERPT_L0_MAX_CHARS)
}

/// Expanded L1 excerpt (<= 500 chars) combining summary and opening body context.
pub fn excerpt_l1(page: &Page) -> String {
    let summary = collapse_whitespace(&page.meta.summary);
    let body_plain = collapse_whitespace(&strip_markdown_headings(&page.body));
    if summary.is_empty() {
        return truncate_chars(&body_plain, EXCERPT_L1_MAX_CHARS);
    }
    if body_plain.is_empty()
        || body_plain
            .to_ascii_lowercase()
            .starts_with(&summary.to_ascii_lowercase())
    {
        let chosen = if body_plain.len() > summary.len() {
            &body_plain
        } else {
            &summary
        };
        return truncate_chars(chosen, EXCERPT_L1_MAX_CHARS);
    }
    let combined = format!("{summary} — {body_plain}");
    truncate_chars(&combined, EXCERPT_L1_MAX_CHARS)
}

/// Returns `true` when `expires_at` has an ISO `YYYY-MM-DD` prefix strictly earlier than `today_ymd`.
pub fn is_expired(expires_at: Option<&str>, today_ymd: &str) -> bool {
    let Some(raw) = expires_at.map(str::trim).filter(|s| s.len() >= 10) else {
        return false;
    };
    let date_prefix = &raw[..10];
    let bytes = date_prefix.as_bytes();
    let valid_date = bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit);
    valid_date && date_prefix < today_ymd
}

/// Lifecycle state of an inter-agent handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffStatus {
    #[default]
    Pending,
    Accepted,
    Cancelled,
}

impl HandoffStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "accepted" => Ok(Self::Accepted),
            "cancelled" | "canceled" => Ok(Self::Cancelled),
            other => Err(format!(
                "invalid handoff status '{other}'; expected 'pending', 'accepted', or 'cancelled'"
            )),
        }
    }
}

impl fmt::Display for HandoffStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Curated inter-agent handoff persisted under `projects/<project_id>/_handoffs/<id>.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub id: String,
    pub status: HandoffStatus,
    pub title: String,
    pub summary: String,
    pub next_steps: Vec<String>,
    pub files: Vec<String>,
    pub from_agent: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Input payload for creating a new handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateHandoffInput {
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub from_agent: Option<String>,
}

/// Renders a `Handoff` as curated Markdown with YAML frontmatter.
pub fn render_handoff_markdown(handoff: &Handoff) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", format_yaml_scalar(&handoff.id)));
    out.push_str(&format!("status: {}\n", handoff.status.as_str()));
    out.push_str(&format!("title: {}\n", format_yaml_scalar(&handoff.title)));
    if let Some(agent) = handoff
        .from_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("from_agent: {}\n", format_yaml_scalar(agent)));
    }
    if !handoff.files.is_empty() {
        out.push_str(&format!("files: {}\n", format_yaml_list(&handoff.files)));
    }
    out.push_str(&format!(
        "created_at: {}\n",
        format_yaml_scalar(&handoff.created_at)
    ));
    out.push_str(&format!(
        "updated_at: {}\n",
        format_yaml_scalar(&handoff.updated_at)
    ));
    out.push_str("---\n\n");

    out.push_str("## Summary\n\n");
    out.push_str(handoff.summary.trim());
    out.push('\n');

    if !handoff.next_steps.is_empty() {
        out.push_str("\n## Next Steps\n\n");
        for step in &handoff.next_steps {
            let clean = step.trim();
            if !clean.is_empty() {
                out.push_str("- ");
                out.push_str(clean);
                out.push('\n');
            }
        }
    }
    out
}

/// Parses a handoff Markdown document back into a `Handoff`.
pub fn parse_handoff_markdown(
    content: &str,
    fallback_id: &str,
    fallback_timestamp: &str,
) -> Result<Handoff, String> {
    let normalized = normalize_newlines(content);
    let (fm_text, body_raw) = split_frontmatter(&normalized);
    let fields = fm_text.map(parse_frontmatter_map).unwrap_or_default();

    let id = fields
        .get("id")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id)
        .to_owned();

    let status = fields
        .get("status")
        .and_then(FmValue::as_scalar)
        .and_then(|s| HandoffStatus::parse(s).ok())
        .unwrap_or(HandoffStatus::Pending);

    let title = fields
        .get("title")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| first_markdown_heading(body_raw))
        .unwrap_or_else(|| id.clone());

    let from_agent = fields
        .get("from_agent")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let files = fields
        .get("files")
        .map(FmValue::as_list)
        .unwrap_or_default();

    let created_at = fields
        .get("created_at")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_timestamp)
        .to_owned();

    let updated_at = fields
        .get("updated_at")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&created_at)
        .to_owned();

    let (body_summary, body_steps) = parse_handoff_sections(body_raw);

    let summary = fields
        .get("summary")
        .and_then(FmValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(body_summary)
        .unwrap_or_default();

    let next_steps = fields
        .get("next_steps")
        .map(FmValue::as_list)
        .filter(|v| !v.is_empty())
        .unwrap_or(body_steps);

    Ok(Handoff {
        id,
        status,
        title,
        summary,
        next_steps,
        files,
        from_agent,
        created_at,
        updated_at,
    })
}

fn parse_handoff_sections(body: &str) -> (Option<String>, Vec<String>) {
    enum Section {
        Preamble,
        Summary,
        NextSteps,
        Other,
    }

    let mut current = Section::Preamble;
    let mut preamble_lines = Vec::new();
    let mut summary_lines = Vec::new();
    let mut steps = Vec::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            let h = heading.trim().to_ascii_lowercase();
            current = if h == "summary" {
                Section::Summary
            } else if h == "next steps" || h == "next_steps" {
                Section::NextSteps
            } else {
                Section::Other
            };
            continue;
        }
        match current {
            Section::Preamble => preamble_lines.push(line),
            Section::Summary => summary_lines.push(line),
            Section::NextSteps => {
                if let Some(item) = trimmed
                    .strip_prefix("- ")
                    .or_else(|| trimmed.strip_prefix("* "))
                {
                    let clean = item.trim();
                    if !clean.is_empty() {
                        steps.push(clean.to_owned());
                    }
                }
            }
            Section::Other => {}
        }
    }

    let summary = {
        let s = summary_lines.join("\n").trim().to_owned();
        if !s.is_empty() {
            Some(s)
        } else {
            let p = preamble_lines.join("\n").trim().to_owned();
            if p.is_empty() { None } else { Some(p) }
        }
    };

    (summary, steps)
}

/// Combines multiple ranked key lists using Reciprocal Rank Fusion (`k = 60.0`)
/// and applies `PROJECT_SCOPE_BOOST` (`1.5x`) to project-scoped keys.
///
/// Ties are broken deterministically by ascending key order.
pub fn rrf_fuse<F>(ranked_lists: &[&[String]], is_project_key: F) -> Vec<(String, f64)>
where
    F: Fn(&str) -> bool,
{
    let mut scores: BTreeMap<String, f64> = BTreeMap::new();
    for list in ranked_lists {
        let mut seen_in_list = HashSet::new();
        for (idx, key) in list.iter().enumerate() {
            if !seen_in_list.insert(key.as_str()) {
                continue;
            }
            let contribution = 1.0 / (RRF_K + (idx as f64 + 1.0));
            *scores.entry(key.clone()).or_insert(0.0) += contribution;
        }
    }

    let mut fused: Vec<(String, f64)> = scores
        .into_iter()
        .map(|(key, score)| {
            let boosted = if is_project_key(&key) {
                score * PROJECT_SCOPE_BOOST
            } else {
                score
            };
            (key, boosted)
        })
        .collect();

    fused.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    fused
}

/// Quality verdict attached to a curated memory page via `memory_feedback`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackVerdict {
    Helpful,
    Stale,
    Wrong,
}

impl FeedbackVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Helpful => "helpful",
            Self::Stale => "stale",
            Self::Wrong => "wrong",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "helpful" => Ok(Self::Helpful),
            "stale" => Ok(Self::Stale),
            "wrong" => Ok(Self::Wrong),
            other => Err(format!(
                "invalid feedback verdict '{other}'; expected 'helpful', 'stale', or 'wrong'"
            )),
        }
    }
}

impl fmt::Display for FeedbackVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Persisted feedback record for a memory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFeedback {
    pub id: i64,
    pub ts: String,
    pub day: String,
    pub project_id: String,
    pub page_ref: String,
    pub verdict: FeedbackVerdict,
    pub note: Option<String>,
    pub agent: String,
}

/// Aggregated access and feedback signals for a single page used to compute
/// temporal decay and reinforcement during search ranking and pruning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageUsageSignals {
    pub read_count: usize,
    pub search_hit_count: usize,
    pub last_accessed_day: Option<String>,
    pub helpful_count: usize,
    pub stale_count: usize,
    pub wrong_count: usize,
}

/// Parses the leading `YYYY-MM-DD` portion of an ISO date/timestamp into days
/// since Unix epoch (1970-01-01) using Howard Hinnant's civil-date algorithm.
fn parse_ymd_days(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.len() < 10 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = trimmed[0..4].parse().ok()?;
    let month: u32 = trimmed[5..7].parse().ok()?;
    let day: u32 = trimmed[8..10].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + i64::from(doe) - 719_468)
}

/// Returns signed whole days between two ISO `YYYY-MM-DD...` strings (`to - from`).
pub fn days_between_ymd(from_iso: &str, to_iso: &str) -> Option<i64> {
    Some(parse_ymd_days(to_iso)? - parse_ymd_days(from_iso)?)
}

/// Computes the salience/decay/reinforcement multiplier applied to a page's
/// base RRF search score:
///
/// `retention = (base_salience * exp(-λ * age_days) + reinforcement_boost) * feedback_factor`
///
/// - Rules (`Kind::Rule`) and `pinned` pages are exempt from age decay (`decay = 1.0`).
/// - Brand-new pages (`age_days == 0`) with no access log or feedback yield `1.0`
///   so fresh vaults preserve exact base RRF scores.
pub fn compute_retention_multiplier(
    kind: Kind,
    pinned: bool,
    updated_at: &str,
    today_ymd: &str,
    signals: Option<&PageUsageSignals>,
) -> f64 {
    let decay_exempt = pinned || kind == Kind::Rule;
    let base_decayed = if decay_exempt {
        1.0
    } else {
        let age_days = days_between_ymd(updated_at, today_ymd).unwrap_or(0).max(0) as f64;
        (-DEFAULT_DECAY_LAMBDA * age_days).exp()
    };

    let (reinforcement, feedback_factor) = match signals {
        Some(sig) => {
            let effective_accesses = sig.read_count as f64 + 0.35 * sig.search_hit_count as f64;
            let reinforcement = if effective_accesses > 0.0 {
                let recency = sig
                    .last_accessed_day
                    .as_deref()
                    .and_then(|d| days_between_ymd(d, today_ymd))
                    .map(|days| (-DEFAULT_DECAY_LAMBDA * days.max(0) as f64).exp())
                    .unwrap_or(0.5);
                0.35 * (1.0 + effective_accesses).ln() * (0.5 + 0.5 * recency)
            } else {
                0.0
            };

            let helpful = (sig.helpful_count.min(4) as f64) * 0.15;
            let stale = (sig.stale_count.min(3) as f64) * 0.25;
            let wrong = (sig.wrong_count.min(2) as f64) * 0.50;
            let fb = (1.0 + helpful - stale - wrong).clamp(0.15, 1.60);
            (reinforcement, fb)
        }
        None => (0.0, 1.0),
    };

    let retained = if decay_exempt {
        (1.0 + reinforcement).clamp(1.0, 2.0)
    } else {
        (base_decayed + reinforcement).clamp(0.25, 2.0)
    };
    retained * feedback_factor
}

// ---------------------------------------------------------------------------
// Internal YAML frontmatter & text helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum FmValue {
    Scalar(String),
    List(Vec<String>),
}

impl FmValue {
    fn as_scalar(&self) -> Option<&str> {
        match self {
            Self::Scalar(s) => Some(s.as_str()),
            Self::List(_) => None,
        }
    }

    fn as_list(&self) -> Vec<String> {
        match self {
            Self::List(items) => items.clone(),
            Self::Scalar(s) => {
                let t = s.trim();
                if t.is_empty() {
                    Vec::new()
                } else {
                    vec![t.to_owned()]
                }
            }
        }
    }
}

fn normalize_newlines(input: &str) -> String {
    let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
    stripped.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn split_frontmatter(input: &str) -> (Option<&str>, &str) {
    let Some(rest) = input.strip_prefix("---\n") else {
        return (None, input);
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim();
        if trimmed == "---" || trimmed == "..." {
            let fm = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }
    // Check if the final line without trailing newline is a closing delimiter.
    if rest.trim() == "---" || rest.trim() == "..." {
        return (Some(""), "");
    }
    (None, input)
}

fn parse_frontmatter_map(fm: &str) -> BTreeMap<String, FmValue> {
    let mut map: BTreeMap<String, FmValue> = BTreeMap::new();
    let mut active_list_key: Option<String> = None;

    for raw_line in fm.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Handle multiline YAML list items under the active key.
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') || raw_line.starts_with("- ") {
            if let Some(item_raw) = trimmed.strip_prefix("- ") {
                if let Some(ref key) = active_list_key {
                    let item = unquote_yaml_scalar(item_raw.trim());
                    if let Some(FmValue::List(items)) = map.get_mut(key) {
                        items.push(item);
                    }
                    continue;
                }
            }
        }

        active_list_key = None;

        let Some((k, v)) = raw_line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let val = v.trim();
        if val.is_empty() {
            map.insert(key.clone(), FmValue::List(Vec::new()));
            active_list_key = Some(key);
        } else if val.starts_with('[') && val.ends_with(']') {
            let items = parse_inline_yaml_list(&val[1..val.len() - 1]);
            map.insert(key, FmValue::List(items));
        } else {
            map.insert(key, FmValue::Scalar(unquote_yaml_scalar(val)));
        }
    }

    map
}

fn parse_inline_yaml_list(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            cur.push(ch);
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            cur.push(ch);
            continue;
        }
        if !in_single && !in_double && ch == ',' {
            let item = unquote_yaml_scalar(cur.trim());
            if !item.is_empty() {
                out.push(item);
            }
            cur.clear();
            continue;
        }
        cur.push(ch);
    }

    let tail = unquote_yaml_scalar(cur.trim());
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') | None => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    raw.to_owned()
}

fn needs_yaml_quotes(s: &str) -> bool {
    if s.is_empty() || s.trim() != s {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "~"
    ) {
        return true;
    }
    if s.starts_with('-') || s.starts_with('?') || s.starts_with(':') {
        return true;
    }
    s.chars().any(|c| {
        matches!(
            c,
            '\n' | '\r'
                | '\t'
                | ':'
                | '#'
                | '['
                | ']'
                | '{'
                | '}'
                | ','
                | '&'
                | '*'
                | '!'
                | '|'
                | '>'
                | '\''
                | '"'
                | '%'
                | '@'
                | '`'
                | '\\'
        )
    })
}

fn format_yaml_scalar(s: &str) -> String {
    if !needs_yaml_quotes(s) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn format_yaml_list(items: &[String]) -> String {
    let rendered: Vec<String> = items.iter().map(|s| format_yaml_scalar(s)).collect();
    format!("[{}]", rendered.join(", "))
}

fn first_markdown_heading(body: &str) -> Option<String> {
    let mut in_fence = false;
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if t.starts_with('#') {
            let heading = t.trim_start_matches('#').trim();
            if !heading.is_empty() {
                return Some(heading.to_owned());
            }
        }
    }
    None
}

fn first_prose_paragraph(body: &str) -> Option<String> {
    let mut in_fence = false;
    let mut buf = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            if !buf.is_empty() {
                break;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if t.is_empty() {
            if !buf.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with('#') || t == "---" || t == "***" {
            if !buf.is_empty() {
                break;
            }
            continue;
        }
        buf.push(t);
    }
    if buf.is_empty() {
        None
    } else {
        Some(collapse_whitespace(&buf.join(" ")))
    }
}

fn strip_markdown_headings(body: &str) -> String {
    let mut in_fence = false;
    let mut lines = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.starts_with('#') || t == "---" {
            continue;
        }
        if !t.is_empty() {
            lines.push(t);
        }
    }
    lines.join(" ")
}

fn humanize_slug(slug: &str) -> String {
    slug.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapses whitespace and truncates `s` to at most `max_chars` Unicode scalar values.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let collapsed = collapse_whitespace(s);
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    if max_chars <= 3 {
        return collapsed.chars().take(max_chars).collect();
    }
    let limit = max_chars - 3;
    let mut cut: String = collapsed.chars().take(limit).collect();
    if let Some(last_space) = cut.rfind(' ') {
        if last_space > limit / 2 {
            cut.truncate(last_space);
        }
    }
    let cut = cut.trim_end();
    format!("{cut}...")
}
