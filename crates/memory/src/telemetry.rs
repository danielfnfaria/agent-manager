//! Local SQLite WAL telemetry store (`<vault>/usage.sqlite`) recording
//! memory tool invocations from MCP sessions and CLI commands.
//!
//! Kept separate from `index.sqlite` so rebuilding or deleting the derived
//! FTS5 index never wipes historical effective-usage metrics. Uses direct
//! `libsqlite3` FFI with zero external database crates and zero network access.

use crate::vault::current_utc;
use chrono::SecondsFormat;
use libc::{c_char, c_int, c_void};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;
use std::ptr;

#[repr(C)]
struct Sqlite3 {
    _private: [u8; 0],
}

#[repr(C)]
struct Sqlite3Stmt {
    _private: [u8; 0],
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_NULL: c_int = 5;

const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_NOMUTEX: c_int = 0x0000_8000;
const SQLITE_TRANSIENT: isize = -1;

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut Sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut Sqlite3) -> c_int;
    fn sqlite3_exec(
        db: *mut Sqlite3,
        sql: *const c_char,
        callback: Option<
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        >,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_busy_timeout(db: *mut Sqlite3, ms: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut Sqlite3) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut Sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut Sqlite3Stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        val: *const c_char,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut Sqlite3Stmt, index: c_int, val: i64) -> c_int;
    fn sqlite3_bind_null(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int;
    fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, i_col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, i_col: c_int) -> i64;
}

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
    raw: *mut Sqlite3,
}

unsafe impl Send for UsageDb {}

impl UsageDb {
    /// Opens or creates the SQLite telemetry database at `path`.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create usage telemetry directory: {e}"))?;
        }

        let path_str = path.to_string_lossy();
        let c_path = CString::new(path_str.as_ref())
            .map_err(|_| "usage telemetry path contains NUL byte".to_owned())?;

        let mut raw: *mut Sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX;
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut raw, flags, ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if raw.is_null() {
                format!("sqlite usage open failed ({rc})")
            } else {
                let err = unsafe {
                    let p = sqlite3_errmsg(raw);
                    if p.is_null() {
                        format!("sqlite usage open failed ({rc})")
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                unsafe {
                    let _ = sqlite3_close_v2(raw);
                }
                err
            };
            return Err(msg);
        }

        unsafe {
            let _ = sqlite3_busy_timeout(raw, 5000);
        }

        let db = Self { raw };
        db.exec_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        db.ensure_schema()?;
        Ok(db)
    }

    fn ensure_schema(&self) -> Result<(), String> {
        self.exec_batch(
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
            CREATE INDEX IF NOT EXISTS idx_usage_page_ref ON usage_events(page_ref);",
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

        let mut stmt = self.prepare(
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
                let mut s = self.prepare(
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
                let mut s = self.prepare(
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
                let mut s = self.prepare(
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
                let mut s = self.prepare(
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

    fn exec_batch(&self, sql: &str) -> Result<(), String> {
        let c_sql = CString::new(sql).map_err(|_| "SQL contains NUL byte".to_owned())?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        let rc =
            unsafe { sqlite3_exec(self.raw, c_sql.as_ptr(), None, ptr::null_mut(), &mut errmsg) };
        if rc != SQLITE_OK {
            let msg = if errmsg.is_null() {
                self.last_error(rc)
            } else {
                let s = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
                unsafe { sqlite3_free(errmsg.cast::<c_void>()) };
                s
            };
            return Err(msg);
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<Stmt<'_>, String> {
        let c_sql = CString::new(sql).map_err(|_| "SQL contains NUL byte".to_owned())?;
        let mut stmt: *mut Sqlite3Stmt = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                c_sql.as_ptr(),
                c_sql.as_bytes().len() as c_int,
                &mut stmt,
                ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(self.last_error(rc));
        }
        Ok(Stmt {
            raw: stmt,
            db: self,
        })
    }

    fn last_error(&self, rc: c_int) -> String {
        unsafe {
            let p = sqlite3_errmsg(self.raw);
            if p.is_null() {
                format!("sqlite error {rc}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

impl Drop for UsageDb {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_close_v2(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

struct Stmt<'a> {
    raw: *mut Sqlite3Stmt,
    db: &'a UsageDb,
}

impl<'a> Stmt<'a> {
    fn bind_str(&mut self, index: usize, value: &str) -> Result<(), String> {
        let rc = unsafe {
            sqlite3_bind_text(
                self.raw,
                index as c_int,
                value.as_ptr().cast::<c_char>(),
                value.len() as c_int,
                SQLITE_TRANSIENT,
            )
        };
        if rc != SQLITE_OK {
            return Err(self.db.last_error(rc));
        }
        Ok(())
    }

    fn bind_opt_str(&mut self, index: usize, value: Option<&str>) -> Result<(), String> {
        match value {
            Some(s) => self.bind_str(index, s),
            None => {
                let rc = unsafe { sqlite3_bind_null(self.raw, index as c_int) };
                if rc != SQLITE_OK {
                    return Err(self.db.last_error(rc));
                }
                Ok(())
            }
        }
    }

    fn bind_i64(&mut self, index: usize, value: i64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, index as c_int, value) };
        if rc != SQLITE_OK {
            return Err(self.db.last_error(rc));
        }
        Ok(())
    }

    fn bind_opt_i64(&mut self, index: usize, value: Option<i64>) -> Result<(), String> {
        match value {
            Some(v) => self.bind_i64(index, v),
            None => {
                let rc = unsafe { sqlite3_bind_null(self.raw, index as c_int) };
                if rc != SQLITE_OK {
                    return Err(self.db.last_error(rc));
                }
                Ok(())
            }
        }
    }

    fn step(&mut self) -> Result<bool, String> {
        let rc = unsafe { sqlite3_step(self.raw) };
        match rc {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            other => Err(self.db.last_error(other)),
        }
    }

    fn text(&self, col: usize) -> Option<String> {
        let c = col as c_int;
        let ty = unsafe { sqlite3_column_type(self.raw, c) };
        if ty == SQLITE_NULL {
            return None;
        }
        let ptr = unsafe { sqlite3_column_text(self.raw, c) };
        if ptr.is_null() {
            return Some(String::new());
        }
        let len = unsafe { sqlite3_column_bytes(self.raw, c) }.max(0) as usize;
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    fn i64(&self, col: usize) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col as c_int) }
    }

    fn opt_i64(&self, col: usize) -> Option<i64> {
        let c = col as c_int;
        let ty = unsafe { sqlite3_column_type(self.raw, c) };
        if ty == SQLITE_NULL {
            None
        } else {
            Some(unsafe { sqlite3_column_int64(self.raw, c) })
        }
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_finalize(self.raw);
            }
            self.raw = ptr::null_mut();
        }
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
