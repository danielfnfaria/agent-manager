//! Zero-LLM vault pruning: removes expired non-pinned pages, cleans up cold
//! per-session checkpoints beyond their age threshold, and surfaces advisory
//! stale/low-retention curated pages for review without auto-deleting them.

use crate::MemoryStore;
use crate::hooks::{DEFAULT_CHECKPOINT_MAX_AGE_DAYS, prune_checkpoints_older_than};
use crate::model::{
    Kind, STALE_RETENTION_THRESHOLD, SearchScope, compute_retention_multiplier, is_expired,
};
use crate::vault::current_utc_ymd;
use serde::{Deserialize, Serialize};

/// Configuration for [`MemoryStore::prune`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneOptions {
    pub scope: SearchScope,
    pub checkpoint_max_age_days: usize,
    pub dry_run: bool,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            scope: SearchScope::All,
            checkpoint_max_age_days: DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
            dry_run: false,
        }
    }
}

/// Non-expired page flagged as stale, wrong, or low-retention for human/agent review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StalePageCandidate {
    pub page_ref: String,
    pub title: String,
    pub updated_at: String,
    pub retention: f64,
    pub stale_count: usize,
    pub wrong_count: usize,
    pub reason: String,
}

/// Summary produced by [`MemoryStore::prune`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PruneReport {
    pub dry_run: bool,
    pub expired_pages_removed: Vec<String>,
    pub cold_checkpoints_removed: Vec<String>,
    pub stale_candidates: Vec<StalePageCandidate>,
}

/// Runs expired-page removal, cold-checkpoint cleanup, and stale-page audit.
pub fn prune_vault(
    store: &MemoryStore,
    project_id: &str,
    opts: &PruneOptions,
) -> Result<PruneReport, String> {
    let today = current_utc_ymd();
    let pages = store.list_pages(project_id, opts.scope)?;
    let signals = store.usage().load_page_signals(project_id).ok();

    let mut expired_pages_removed = Vec::new();
    let mut stale_candidates = Vec::new();

    for page in &pages {
        let exempt = page.meta.pinned || page.meta.kind == Kind::Rule;
        if is_expired(page.meta.expires_at.as_deref(), &today) && !exempt {
            if !opts.dry_run {
                let _ = store.vault().delete_page(project_id, &page.meta.page_ref)?;
            }
            expired_pages_removed.push(page.meta.page_ref.clone());
            continue;
        }

        let sig = signals.as_ref().and_then(|m| m.get(&page.meta.page_ref));
        let retention = compute_retention_multiplier(
            page.meta.kind,
            page.meta.pinned,
            &page.meta.updated_at,
            &today,
            sig,
        );
        let stale_count = sig.map_or(0, |s| s.stale_count);
        let wrong_count = sig.map_or(0, |s| s.wrong_count);

        if let Some(reason) = stale_reason(exempt, retention, stale_count, wrong_count) {
            stale_candidates.push(StalePageCandidate {
                page_ref: page.meta.page_ref.clone(),
                title: page.meta.title.clone(),
                updated_at: page.meta.updated_at.clone(),
                retention,
                stale_count,
                wrong_count,
                reason,
            });
        }
    }

    if !opts.dry_run && !expired_pages_removed.is_empty() {
        store.sync(project_id)?;
    }

    let cold_checkpoints_removed = if opts.scope == SearchScope::Global {
        Vec::new()
    } else {
        prune_checkpoints_older_than(
            store.vault().root(),
            project_id,
            opts.checkpoint_max_age_days,
            &today,
            opts.dry_run,
        )
    };

    stale_candidates.sort_by(|a, b| {
        b.wrong_count
            .cmp(&a.wrong_count)
            .then_with(|| b.stale_count.cmp(&a.stale_count))
            .then_with(|| a.retention.total_cmp(&b.retention))
            .then_with(|| a.page_ref.cmp(&b.page_ref))
    });

    Ok(PruneReport {
        dry_run: opts.dry_run,
        expired_pages_removed,
        cold_checkpoints_removed,
        stale_candidates,
    })
}

fn stale_reason(
    exempt: bool,
    retention: f64,
    stale_count: usize,
    wrong_count: usize,
) -> Option<String> {
    if wrong_count > 0 {
        return Some(format!("flagged wrong ({wrong_count}x)"));
    }
    if stale_count > 0 {
        return Some(format!("flagged stale ({stale_count}x)"));
    }
    if !exempt && retention < STALE_RETENTION_THRESHOLD {
        return Some(format!("cold (retention {retention:.2})"));
    }
    None
}
