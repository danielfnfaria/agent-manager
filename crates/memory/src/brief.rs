//! Deterministic, zero-LLM session briefing compiler.
//!
//! Packs pending handoffs, project rules, global rules, and the project page
//! index into a strict character budget (`1_500..=20_000`, default `6_000`).

use crate::MemoryStore;
use crate::hooks::{BRIEF_MAX_CHECKPOINTS, SessionCheckpoint, list_checkpoints, redact_sensitive};
use crate::model::{
    Handoff, Kind, Page, SearchScope, excerpt_l0, excerpt_l1, is_expired, truncate_chars,
};
use crate::vault::current_utc_ymd;
use serde::{Deserialize, Serialize};

/// Default briefing character budget.
pub const DEFAULT_BRIEF_MAX_CHARS: usize = 6_000;

/// Minimum allowed briefing character budget.
pub const MIN_BRIEF_MAX_CHARS: usize = 1_500;

/// Maximum allowed briefing character budget.
pub const MAX_BRIEF_MAX_CHARS: usize = 20_000;

/// Summary counters for a compiled briefing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefStats {
    pub chars: usize,
    pub max_chars: usize,
    pub project_pages: usize,
    pub global_rules: usize,
    pub pending_handoffs: usize,
    #[serde(default)]
    pub recent_checkpoints: usize,
}

/// Compiled session briefing ready to inject into an agent context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Briefing {
    pub project_id: String,
    pub rendered: String,
    pub stats: BriefStats,
}

/// Compiles a deterministic briefing for `project_id` within `max_chars`
/// (clamped to `1_500..=20_000`).
pub fn build_brief(
    store: &MemoryStore,
    project_id: &str,
    max_chars: usize,
) -> Result<Briefing, String> {
    build_brief_excluding_session(store, project_id, max_chars, None)
}

/// Compiles a deterministic briefing for `project_id` within `max_chars`,
/// optionally excluding `exclude_session_id`'s own checkpoint so a running
/// session only sees continuity checkpoints from prior or sibling sessions.
pub fn build_brief_excluding_session(
    store: &MemoryStore,
    project_id: &str,
    max_chars: usize,
    exclude_session_id: Option<&str>,
) -> Result<Briefing, String> {
    let budget = max_chars.clamp(MIN_BRIEF_MAX_CHARS, MAX_BRIEF_MAX_CHARS);

    // Ensure SQLite index is up to date with manual edits on disk.
    store.sync(project_id)?;

    let today = current_utc_ymd();
    let pending_handoffs = store.list_handoffs(project_id, false)?;
    let recent_checkpoints = list_checkpoints(
        store.vault().root(),
        project_id,
        exclude_session_id,
        BRIEF_MAX_CHECKPOINTS,
    );

    let project_pages_all: Vec<Page> = store
        .list_pages(project_id, SearchScope::Project)?
        .into_iter()
        .filter(|p| !is_expired(p.meta.expires_at.as_deref(), &today))
        .collect();

    let (project_rules, project_index_pages): (Vec<&Page>, Vec<&Page>) = project_pages_all
        .iter()
        .partition(|p| p.meta.kind == Kind::Rule);

    let global_pages_all: Vec<Page> = store
        .list_pages(project_id, SearchScope::Global)?
        .into_iter()
        .filter(|p| !is_expired(p.meta.expires_at.as_deref(), &today))
        .collect();

    let global_rules: Vec<&Page> = global_pages_all
        .iter()
        .filter(|p| p.meta.kind == Kind::Rule)
        .collect();

    let mut out = String::with_capacity(budget.min(8_192));
    append_within_budget(
        &mut out,
        &format!("# Memory Brief ({project_id})\n"),
        budget,
    );

    // 1. Pending handoffs (highest priority).
    if !pending_handoffs.is_empty() {
        let section = format_pending_handoffs(&pending_handoffs);
        append_section_clipped(&mut out, "\n## Pending Handoffs\n\n", &section, budget);
    }

    // 1b. Recent passive session checkpoints (bounded so rules and index always fit).
    if !recent_checkpoints.is_empty() {
        let section = format_recent_checkpoints(&recent_checkpoints);
        let cp_cap = (out.chars().count() + (budget / 3).min(1_500)).min(budget);
        append_section_clipped(
            &mut out,
            "\n## Recent Session Checkpoints\n\n",
            &section,
            cp_cap,
        );
    }

    // 2. Project rules (`projects/<id>/_rules/*.md`).
    if !project_rules.is_empty() {
        let mut block = String::new();
        for rule in &project_rules {
            block.push_str(&format_rule_entry(rule));
        }
        append_section_clipped(&mut out, "\n## Project Rules\n\n", &block, budget);
    }

    // 3. Global rules (`_global/_rules/*.md`) with explicit precedence note.
    if !global_rules.is_empty() {
        let mut block =
            String::from("_Note: project rules override global rules whenever they conflict._\n\n");
        for rule in &global_rules {
            block.push_str(&format_rule_entry(rule));
        }
        append_section_clipped(&mut out, "\n## Global Rules\n\n", &block, budget);
    }

    // 4. Project pages index (L0 lines first; deepen to L1 while budget allows).
    if !project_index_pages.is_empty() {
        let header = "\n## Project Index\n\n";
        let remaining = budget.saturating_sub(out.chars().count());
        if remaining > header.chars().count() + 16 {
            let index_budget = remaining - header.chars().count();
            let index_block = build_project_index(&project_index_pages, index_budget);
            if !index_block.is_empty() {
                append_within_budget(&mut out, header, budget);
                append_within_budget(&mut out, &index_block, budget);
            }
        }
    }

    if pending_handoffs.is_empty()
        && recent_checkpoints.is_empty()
        && project_rules.is_empty()
        && global_rules.is_empty()
        && project_index_pages.is_empty()
    {
        append_within_budget(
            &mut out,
            "\nNo memory pages or pending handoffs recorded for this project yet.\n",
            budget,
        );
    }

    let chars = out.chars().count();
    Ok(Briefing {
        project_id: project_id.to_owned(),
        rendered: out,
        stats: BriefStats {
            chars,
            max_chars: budget,
            project_pages: project_pages_all.len(),
            global_rules: global_rules.len(),
            pending_handoffs: pending_handoffs.len(),
            recent_checkpoints: recent_checkpoints.len(),
        },
    })
}

fn format_recent_checkpoints(checkpoints: &[SessionCheckpoint]) -> String {
    let mut out = String::from(
        "_Tip: call `memory_session_read` with a `session_id` (or `latest: true`) for full multi-turn context, or `memory_sessions` to list more._\n\n",
    );
    for cp in checkpoints {
        let branch_part = cp
            .branch
            .as_deref()
            .map(|b| format!(" · branch `{b}`"))
            .unwrap_or_default();
        let turns = cp.turn_count();
        let turns_label = if turns == 1 {
            "1 turn".to_owned()
        } else {
            format!("{turns} turns")
        };
        out.push_str(&format!(
            "### {} · `{}` ({}, {}, {}{})\n",
            cp.agent,
            cp.session_id,
            cp.effective_status(),
            turns_label,
            cp.updated_at,
            branch_part
        ));
        if let Some(goal) = &cp.last_user_prompt {
            out.push_str(&format!(
                "- Last goal: {}\n",
                truncate_chars(&redact_sensitive(goal), 220)
            ));
        }
        if let Some(summary) = &cp.last_assistant_summary {
            out.push_str(&format!(
                "- Last output: {}\n",
                truncate_chars(&redact_sensitive(summary), 280)
            ));
        }
        if !cp.touched_files.is_empty() {
            let files: Vec<String> = cp
                .touched_files
                .iter()
                .map(|f| redact_sensitive(f))
                .collect();
            out.push_str(&format!("- Files: {}\n", files.join(", ")));
        }
        if !cp.detected_preferences.is_empty() {
            let joined = cp
                .detected_preferences
                .iter()
                .take(3)
                .map(|p| truncate_chars(&redact_sensitive(p), 120))
                .collect::<Vec<_>>()
                .join(" ; ");
            out.push_str(&format!("- Detected preferences: {joined}\n"));
        }
        if !cp.recent_tools.is_empty() {
            let summary_parts: Vec<String> = cp
                .recent_tools
                .iter()
                .rev()
                .take(3)
                .rev()
                .map(|t| {
                    let status = if t.is_error { "!" } else { "" };
                    match t.input.as_deref() {
                        Some(inp) => format!(
                            "{}{}({})",
                            t.tool,
                            status,
                            truncate_chars(&redact_sensitive(inp), 48)
                        ),
                        None => format!("{}{}", t.tool, status),
                    }
                })
                .collect();
            out.push_str(&format!("- Recent tools: {}\n", summary_parts.join(", ")));
        }
        out.push('\n');
    }
    out
}

fn format_pending_handoffs(handoffs: &[Handoff]) -> String {
    let mut out = String::new();
    if let Some(latest) = handoffs.first() {
        out.push_str(&format!("### {} (`{}`)\n", latest.title, latest.id));
        if let Some(agent) = &latest.from_agent {
            out.push_str(&format!("- From: {agent} ({})\n", latest.created_at));
        } else {
            out.push_str(&format!("- Created: {}\n", latest.created_at));
        }
        out.push_str(&format!("- Summary: {}\n", latest.summary.trim()));
        if !latest.next_steps.is_empty() {
            out.push_str("- Next steps:\n");
            for step in &latest.next_steps {
                out.push_str(&format!("  - {step}\n"));
            }
        }
        if !latest.files.is_empty() {
            out.push_str(&format!("- Files: {}\n", latest.files.join(", ")));
        }
    }
    if handoffs.len() > 1 {
        out.push_str("\nAdditional pending handoffs:\n");
        for h in &handoffs[1..] {
            out.push_str(&format!(
                "- `{}` — {}: {}\n",
                h.id,
                h.title,
                truncate_chars(&h.summary, 140)
            ));
        }
    }
    out
}

fn format_rule_entry(rule: &Page) -> String {
    let mut s = format!("### {} (`{}`)\n", rule.meta.title, rule.meta.page_ref);
    let body = rule.body.trim();
    if body.is_empty() {
        s.push_str(&rule.meta.summary);
        s.push_str("\n\n");
    } else {
        s.push_str(body);
        s.push_str("\n\n");
    }
    s
}

fn build_project_index(pages: &[&Page], budget: usize) -> String {
    // First compute compact L0 lines.
    let l0_lines: Vec<String> = pages
        .iter()
        .map(|p| {
            format!(
                "- {} — {}: {}\n",
                p.meta.page_ref,
                p.meta.title,
                excerpt_l0(p)
            )
        })
        .collect();

    let total_l0_chars: usize = l0_lines.iter().map(|l| l.chars().count()).sum();
    if total_l0_chars >= budget {
        // Pack as many L0 lines as fit in budget.
        let mut out = String::new();
        for line in l0_lines {
            if out.chars().count() + line.chars().count() > budget {
                break;
            }
            out.push_str(&line);
        }
        return out;
    }

    // All L0 lines fit with spare budget; progressively deepen entries to L1.
    let mut lines = l0_lines;
    let mut used = total_l0_chars;
    for (idx, page) in pages.iter().enumerate() {
        let l1_line = format!(
            "- {} — {}: {}\n",
            page.meta.page_ref,
            page.meta.title,
            excerpt_l1(page)
        );
        let old_len = lines[idx].chars().count();
        let new_len = l1_line.chars().count();
        if new_len > old_len && used - old_len + new_len <= budget {
            used = used - old_len + new_len;
            lines[idx] = l1_line;
        }
    }
    lines.concat()
}

fn append_within_budget(out: &mut String, text: &str, budget: usize) {
    let current = out.chars().count();
    if current >= budget {
        return;
    }
    let remaining = budget - current;
    if text.chars().count() <= remaining {
        out.push_str(text);
    } else {
        let clipped: String = text.chars().take(remaining).collect();
        out.push_str(&clipped);
    }
}

fn append_section_clipped(out: &mut String, header: &str, body: &str, budget: usize) {
    let current = out.chars().count();
    let header_len = header.chars().count();
    if current + header_len + 8 > budget {
        return;
    }
    out.push_str(header);
    let remaining = budget - (current + header_len);
    if body.chars().count() <= remaining {
        out.push_str(body);
    } else if remaining > 4 {
        let take = remaining - 4;
        let clipped: String = body.chars().take(take).collect();
        out.push_str(clipped.trim_end());
        out.push_str("...\n");
    }
}
