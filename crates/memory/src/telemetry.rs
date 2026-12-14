//! Local SQLite WAL telemetry store (`<vault>/usage.sqlite`) recording
//! memory tool invocations from MCP sessions and CLI commands.
//!
//! Kept separate from `index.sqlite` so rebuilding or deleting the derived
//! FTS5 index never wipes historical effective-usage metrics. Uses direct
//! `libsqlite3` FFI with zero external database crates and zero network access.

use crate::model::{FeedbackVerdict, PageFeedback, PageUsageSignals};
use crate::sqlite::{Conn, Stmt};
use crate::vault::current_utc;
use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Origin channel of a recorded memory operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageSource {
    Mcp,
    Cli,
}

impl UsageSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Cli => "cli",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cli" => Self::Cli,
            _ => Self::Mcp,
        }
    }
}

/// Payload for recording a single memory usage event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEventInput {
    pub ts: Option<String>,
    pub source: UsageSource,
    pub agent: String,
    pub session_key: Option<String>,
    pub project_id: String,
    pub tool: String,
    pub action: Option<String>,
    pub scope: Option<String>,
    pub page_ref: Option<String>,
    pub query: Option<String>,
    pub hit_count: Option<usize>,
    pub top_refs: Vec<String>,
    pub chars_returned: Option<usize>,
    pub budget_chars: Option<usize>,
    pub truncated: Option<bool>,
    pub duration_ms: Option<u64>,
    pub ok: bool,
}

/// Persisted memory usage telemetry row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub id: i64,
    pub ts: String,
    pub day: String,
    pub source: UsageSource,
    pub agent: String,
    pub session_key: Option<String>,
    pub project_id: String,
    pub tool: String,
    pub action: Option<String>,
    pub scope: Option<String>,
    pub page_ref: Option<String>,
    pub query: Option<String>,
    pub hit_count: Option<usize>,
    pub top_refs: Vec<String>,
    pub chars_returned: Option<usize>,
    pub budget_chars: Option<usize>,
    pub truncated: Option<bool>,
    pub duration_ms: Option<u64>,
    pub ok: bool,
}

/// Normalizes an agent label from CLI flags or MCP `clientInfo.name`.
pub fn normalize_agent_label(raw: Option<&str>) -> String {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "unknown".to_owned();
    };
    let lower = text.to_ascii_lowercase();
    if lower == "claude" || lower.contains("claude") {
        return "claude".to_owned();
    }
    if lower == "agy" || lower.contains("antigravity") {
        return "agy".to_owned();
    }
    if lower.contains("opencode") {
        return "opencode".to_owned();
    }
    if lower.contains("codex") {
        return "codex".to_owned();
    }
    if lower == "cli" {
        return "cli".to_owned();
    }
    lower.chars().take(40).collect()
}

/// Read-write handle to `<vault>/usage.sqlite`.
#[derive(Debug)]
pub struct UsageDb {
    conn: Conn,
}

impl UsageDb {
    /// Opens or creates the SQLite telemetry database at `path`.
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Conn::open(path, "usage telemetry")?;
        conn.exec_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        let db = Self { conn };
        db.ensure_schema()?;
        Ok(db)
    }

    fn ensure_schema(&self) -> Result<(), String> {
        self.conn.exec_batch(
            "CREATE TABLE IF NOT EXISTS usage_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                day TEXT NOT NULL,
                source TEXT NOT NULL,
                agent TEXT NOT NULL,
                session_key TEXT,
                project_id TEXT NOT NULL,
                tool TEXT NOT NULL,
                action TEXT,
                scope TEXT,
                page_ref TEXT,
                query TEXT,
                hit_count INTEGER,
                top_refs_json TEXT,
                chars_returned INTEGER,
                budget_chars INTEGER,
                truncated INTEGER,
                duration_ms INTEGER,
                ok INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_usage_day ON usage_events(day);
            CREATE INDEX IF NOT EXISTS idx_usage_project_day ON usage_events(project_id, day);
            CREATE INDEX IF NOT EXISTS idx_usage_tool ON usage_events(tool);
            CREATE INDEX IF NOT EXISTS idx_usage_page_ref ON usage_events(page_ref);
            CREATE INDEX IF NOT EXISTS idx_usage_session_brief
                ON usage_events(project_id, session_key, tool);

            CREATE TABLE IF NOT EXISTS page_feedback (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                day TEXT NOT NULL,
                project_id TEXT NOT NULL,
                page_ref TEXT NOT NULL,
                verdict TEXT NOT NULL,
                note TEXT,
                agent TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_feedback_project_page
                ON page_feedback(project_id, page_ref);",
        )
    }

    /// Inserts a single usage telemetry event.
    pub fn record(&self, input: &UsageEventInput) -> Result<(), String> {
        let ts = input
            .ts
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() >= 10)
            .map(str::to_owned)
            .unwrap_or_else(|| current_utc().to_rfc3339_opts(SecondsFormat::Secs, true));
        let day = ts[..10].to_owned();
        let agent = normalize_agent_label(Some(&input.agent));
        let top_refs_json = if input.top_refs.is_empty() {
            None
        } else {
            serde_json::to_string(&input.top_refs).ok()
        };

        let mut stmt = self.conn.prepare(
            "INSERT INTO usage_events (
                ts, day, source, agent, session_key, project_id, tool, action, scope,
                page_ref, query, hit_count, top_refs_json, chars_returned, budget_chars,
                truncated, duration_ms, ok
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18
             )",
        )?;
        stmt.bind_str(1, &ts)?;
        stmt.bind_str(2, &day)?;
        stmt.bind_str(3, input.source.as_str())?;
        stmt.bind_str(4, &agent)?;
        stmt.bind_opt_str(5, input.session_key.as_deref())?;
        stmt.bind_str(6, &input.project_id)?;
        stmt.bind_str(7, &input.tool)?;
        stmt.bind_opt_str(8, input.action.as_deref())?;
        stmt.bind_opt_str(9, input.scope.as_deref())?;
        stmt.bind_opt_str(10, input.page_ref.as_deref())?;
        stmt.bind_opt_str(11, input.query.as_deref())?;
        stmt.bind_opt_i64(12, input.hit_count.map(|n| n as i64))?;
        stmt.bind_opt_str(13, top_refs_json.as_deref())?;
        stmt.bind_opt_i64(14, input.chars_returned.map(|n| n as i64))?;
        stmt.bind_opt_i64(15, input.budget_chars.map(|n| n as i64))?;
        stmt.bind_opt_i64(16, input.truncated.map(i64::from))?;
        stmt.bind_opt_i64(17, input.duration_ms.map(|n| n.min(i64::MAX as u64) as i64))?;
        stmt.bind_i64(18, i64::from(input.ok))?;
        let _ = stmt.step()?;
        Ok(())
    }

    /// Loads telemetry events newest-first matching optional `project_id` and `since_day` (`YYYY-MM-DD`).
    pub fn load_events(
        &self,
        project_id: Option<&str>,
        since_day: Option<&str>,
        limit: usize,
    ) -> Result<Vec<UsageEvent>, String> {
        let limit = limit.clamp(1, 50_000) as i64;
        let mut stmt = match (project_id, since_day) {
            (Some(pid), Some(day)) => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, source, agent, session_key, project_id, tool, action, scope,
                            page_ref, query, hit_count, top_refs_json, chars_returned, budget_chars,
                            truncated, duration_ms, ok
                     FROM usage_events
                     WHERE project_id = ?1 AND day >= ?2
                     ORDER BY id DESC
                     LIMIT ?3",
                )?;
                s.bind_str(1, pid)?;
                s.bind_str(2, day)?;
                s.bind_i64(3, limit)?;
                s
            }
            (Some(pid), None) => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, source, agent, session_key, project_id, tool, action, scope,
                            page_ref, query, hit_count, top_refs_json, chars_returned, budget_chars,
                            truncated, duration_ms, ok
                     FROM usage_events
                     WHERE project_id = ?1
                     ORDER BY id DESC
                     LIMIT ?2",
                )?;
                s.bind_str(1, pid)?;
                s.bind_i64(2, limit)?;
                s
            }
            (None, Some(day)) => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, source, agent, session_key, project_id, tool, action, scope,
                            page_ref, query, hit_count, top_refs_json, chars_returned, budget_chars,
                            truncated, duration_ms, ok
                     FROM usage_events
                     WHERE day >= ?1
                     ORDER BY id DESC
                     LIMIT ?2",
                )?;
                s.bind_str(1, day)?;
                s.bind_i64(2, limit)?;
                s
            }
            (None, None) => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, source, agent, session_key, project_id, tool, action, scope,
                            page_ref, query, hit_count, top_refs_json, chars_returned, budget_chars,
                            truncated, duration_ms, ok
                     FROM usage_events
                     ORDER BY id DESC
                     LIMIT ?1",
                )?;
                s.bind_i64(1, limit)?;
                s
            }
        };

        let mut events = Vec::new();
        while stmt.step()? {
            events.push(row_to_event(&stmt));
        }
        Ok(events)
    }

    /// Returns `true` when `session_key` has already received a hook briefing
    /// (`SessionStart`, prompt fallback, or explicit reload) for `project_id`.
    pub fn has_session_brief_delivery(
        &self,
        project_id: &str,
        session_key: &str,
    ) -> Result<bool, String> {
        let mut stmt = self.conn.prepare(
            "SELECT 1
             FROM usage_events
             WHERE project_id = ?1
               AND session_key = ?2
               AND tool = 'memory_brief'
               AND ok = 1
               AND action IN ('hook_session_start', 'hook_prompt_fallback', 'hook_prompt_reload')
             LIMIT 1",
        )?;
        stmt.bind_str(1, project_id)?;
        stmt.bind_str(2, session_key)?;
        stmt.step()
    }

    /// Records a quality verdict (`helpful`, `stale`, or `wrong`) for `page_ref`.
    pub fn record_feedback(
        &self,
        project_id: &str,
        page_ref: &str,
        verdict: FeedbackVerdict,
        note: Option<&str>,
        agent: &str,
    ) -> Result<PageFeedback, String> {
        let ts = current_utc().to_rfc3339_opts(SecondsFormat::Secs, true);
        let day = ts[..10].to_owned();
        let norm_agent = normalize_agent_label(Some(agent));
        let clean_note = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let mut stmt = self.conn.prepare(
            "INSERT INTO page_feedback (ts, day, project_id, page_ref, verdict, note, agent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        stmt.bind_str(1, &ts)?;
        stmt.bind_str(2, &day)?;
        stmt.bind_str(3, project_id)?;
        stmt.bind_str(4, page_ref)?;
        stmt.bind_str(5, verdict.as_str())?;
        stmt.bind_opt_str(6, clean_note.as_deref())?;
        stmt.bind_str(7, &norm_agent)?;
        let _ = stmt.step()?;

        let mut id_stmt = self.conn.prepare("SELECT last_insert_rowid()")?;
        let id = if id_stmt.step()? { id_stmt.i64(0) } else { 0 };

        Ok(PageFeedback {
            id,
            ts,
            day,
            project_id: project_id.to_owned(),
            page_ref: page_ref.to_owned(),
            verdict,
            note: clean_note,
            agent: norm_agent,
        })
    }

    /// Lists feedback entries newest-first for `project_id`, optionally filtered by `page_ref`.
    pub fn list_feedback(
        &self,
        project_id: &str,
        page_ref: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PageFeedback>, String> {
        let limit = limit.clamp(1, 5_000) as i64;
        let mut stmt = match page_ref {
            Some(pref) => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, project_id, page_ref, verdict, note, agent
                     FROM page_feedback
                     WHERE (project_id = ?1 OR page_ref LIKE 'global:%')
                       AND page_ref = ?2
                     ORDER BY id DESC
                     LIMIT ?3",
                )?;
                s.bind_str(1, project_id)?;
                s.bind_str(2, pref)?;
                s.bind_i64(3, limit)?;
                s
            }
            None => {
                let mut s = self.conn.prepare(
                    "SELECT id, ts, day, project_id, page_ref, verdict, note, agent
                     FROM page_feedback
                     WHERE project_id = ?1 OR page_ref LIKE 'global:%'
                     ORDER BY id DESC
                     LIMIT ?2",
                )?;
                s.bind_str(1, project_id)?;
                s.bind_i64(2, limit)?;
                s
            }
        };

        let mut out = Vec::new();
        while stmt.step()? {
            if let Ok(verdict) = FeedbackVerdict::parse(&stmt.text(5).unwrap_or_default()) {
                out.push(PageFeedback {
                    id: stmt.i64(0),
                    ts: stmt.text(1).unwrap_or_default(),
                    day: stmt.text(2).unwrap_or_default(),
                    project_id: stmt.text(3).unwrap_or_default(),
                    page_ref: stmt.text(4).unwrap_or_default(),
                    verdict,
                    note: stmt.text(6),
                    agent: stmt.text(7).unwrap_or_else(|| "unknown".to_owned()),
                });
            }
        }
        Ok(out)
    }

    /// Aggregates per-page access counts, last access day, and feedback counts
    /// for all pages relevant to `project_id` (plus global pages).
    pub fn load_page_signals(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, PageUsageSignals>, String> {
        let mut map: HashMap<String, PageUsageSignals> = HashMap::new();
        self.accumulate_read_signals(project_id, &mut map)?;
        self.accumulate_search_signals(project_id, &mut map)?;
        self.accumulate_feedback_signals(project_id, &mut map)?;
        Ok(map)
    }

    fn accumulate_read_signals(
        &self,
        project_id: &str,
        map: &mut HashMap<String, PageUsageSignals>,
    ) -> Result<(), String> {
        let mut stmt = self.conn.prepare(
            "SELECT page_ref, COUNT(*), MAX(day)
             FROM usage_events
             WHERE ok = 1
               AND tool = 'memory_read'
               AND page_ref IS NOT NULL
               AND (project_id = ?1 OR page_ref LIKE 'global:%')
             GROUP BY page_ref",
        )?;
        stmt.bind_str(1, project_id)?;
        while stmt.step()? {
            let Some(page_ref) = stmt.text(0) else {
                continue;
            };
            let count = stmt.i64(1).max(0) as usize;
            let last_day = stmt.text(2);
            let entry = map.entry(page_ref).or_default();
            entry.read_count = entry.read_count.saturating_add(count);
            update_latest_day(&mut entry.last_accessed_day, last_day);
        }
        Ok(())
    }

    fn accumulate_search_signals(
        &self,
        project_id: &str,
        map: &mut HashMap<String, PageUsageSignals>,
    ) -> Result<(), String> {
        let mut stmt = self.conn.prepare(
            "SELECT day, top_refs_json
             FROM usage_events
             WHERE ok = 1
               AND tool = 'memory_search'
               AND top_refs_json IS NOT NULL
               AND project_id = ?1",
        )?;
        stmt.bind_str(1, project_id)?;
        while stmt.step()? {
            let day = stmt.text(0);
            let Some(raw) = stmt.text(1) else {
                continue;
            };
            let Ok(refs) = serde_json::from_str::<Vec<String>>(&raw) else {
                continue;
            };
            for pref in refs {
                let entry = map.entry(pref).or_default();
                entry.search_hit_count = entry.search_hit_count.saturating_add(1);
                update_latest_day(&mut entry.last_accessed_day, day.clone());
            }
        }
        Ok(())
    }

    fn accumulate_feedback_signals(
        &self,
        project_id: &str,
        map: &mut HashMap<String, PageUsageSignals>,
    ) -> Result<(), String> {
        let mut stmt = self.conn.prepare(
            "SELECT page_ref, verdict, COUNT(*)
             FROM page_feedback
             WHERE project_id = ?1 OR page_ref LIKE 'global:%'
             GROUP BY page_ref, verdict",
        )?;
        stmt.bind_str(1, project_id)?;
        while stmt.step()? {
            let Some(page_ref) = stmt.text(0) else {
                continue;
            };
            let verdict = stmt.text(1).unwrap_or_default();
            let count = stmt.i64(2).max(0) as usize;
            let entry = map.entry(page_ref).or_default();
            match verdict.as_str() {
                "helpful" => entry.helpful_count = entry.helpful_count.saturating_add(count),
                "stale" => entry.stale_count = entry.stale_count.saturating_add(count),
                "wrong" => entry.wrong_count = entry.wrong_count.saturating_add(count),
                _ => {}
            }
        }
        Ok(())
    }
}

fn update_latest_day(target: &mut Option<String>, candidate: Option<String>) {
    let Some(cand) = candidate.filter(|s| s.len() >= 10) else {
        return;
    };
    let should_replace = target.as_deref().is_none_or(|cur| cand.as_str() > cur);
    if should_replace {
        *target = Some(cand);
    }
}

fn row_to_event(stmt: &Stmt<'_>) -> UsageEvent {
    let top_refs: Vec<String> = stmt
        .text(13)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    UsageEvent {
        id: stmt.i64(0),
        ts: stmt.text(1).unwrap_or_default(),
        day: stmt.text(2).unwrap_or_default(),
        source: UsageSource::parse(&stmt.text(3).unwrap_or_default()),
        agent: stmt.text(4).unwrap_or_else(|| "unknown".to_owned()),
        session_key: stmt.text(5),
        project_id: stmt.text(6).unwrap_or_default(),
        tool: stmt.text(7).unwrap_or_default(),
        action: stmt.text(8),
        scope: stmt.text(9),
        page_ref: stmt.text(10),
        query: stmt.text(11),
        hit_count: stmt.opt_i64(12).map(|n| n.max(0) as usize),
        top_refs,
        chars_returned: stmt.opt_i64(14).map(|n| n.max(0) as usize),
        budget_chars: stmt.opt_i64(15).map(|n| n.max(0) as usize),
        truncated: stmt.opt_i64(16).map(|n| n != 0),
        duration_ms: stmt.opt_i64(17).map(|n| n.max(0) as u64),
        ok: stmt.i64(18) != 0,
    }
}
