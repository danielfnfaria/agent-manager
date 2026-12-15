//! Shared thin `libsqlite3` C FFI wrapper used internally by `db` and `telemetry`.
//!
//! All `unsafe` SQLite FFI lives exclusively in this module so callers work
//! strictly with safe `Conn` and `Stmt` handles.

use libc::{c_char, c_int, c_void};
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

const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_URI: c_int = 0x0000_0040;
const SQLITE_OPEN_NOMUTEX: c_int = 0x0000_8000;

/// Special destructor instructing SQLite to copy bound strings immediately.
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
    fn sqlite3_reset(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut Sqlite3Stmt) -> c_int;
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
    fn sqlite3_column_double(stmt: *mut Sqlite3Stmt, i_col: c_int) -> f64;
}

/// Owned read-write SQLite database connection handle.
#[derive(Debug)]
pub(crate) struct Conn {
    raw: *mut Sqlite3,
}

// Each `Conn` owns its connection handle exclusively with `SQLITE_OPEN_NOMUTEX`.
unsafe impl Send for Conn {}

impl Conn {
    /// Opens or creates a SQLite database at `path` with a 5s busy timeout.
    pub(crate) fn open(path: &Path, label: &str) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {label} directory: {e}"))?;
        }

        let path_str = path.to_string_lossy();
        let c_path = CString::new(path_str.as_ref())
            .map_err(|_| format!("{label} path contains NUL byte"))?;

        let mut raw: *mut Sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX;
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut raw, flags, ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if raw.is_null() {
                format!("sqlite {label} open failed ({rc})")
            } else {
                let err = unsafe {
                    let p = sqlite3_errmsg(raw);
                    if p.is_null() {
                        format!("sqlite {label} open failed ({rc})")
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

        Ok(Self { raw })
    }

    /// Opens an existing SQLite database strictly read-only (`mode=ro`, falling
    /// back to `mode=ro&immutable=1` when the directory is read-only).
    pub(crate) fn open_readonly(path: &Path) -> Result<Self, String> {
        // Ensure file exists and is readable without creating anything on disk.
        fs::File::open(path).map_err(|e| format!("failed to open '{}': {e}", path.display()))?;

        let uri_ro = build_readonly_uri(path, false);
        match Self::open_uri_readonly(&uri_ro) {
            Ok(db) => {
                if db.prepare("SELECT 1 FROM sqlite_master LIMIT 1").is_ok() {
                    return Ok(db);
                }
                drop(db);
                let uri_imm = build_readonly_uri(path, true);
                Self::open_uri_readonly(&uri_imm)
            }
            Err(_) => {
                let uri_imm = build_readonly_uri(path, true);
                Self::open_uri_readonly(&uri_imm)
            }
        }
    }

    fn open_uri_readonly(uri: &str) -> Result<Self, String> {
        let c_uri = CString::new(uri).map_err(|_| "sqlite URI contains NUL byte".to_owned())?;
        let mut raw: *mut Sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOMUTEX;
        let rc = unsafe { sqlite3_open_v2(c_uri.as_ptr(), &mut raw, flags, ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if raw.is_null() {
                format!("sqlite readonly open failed ({rc})")
            } else {
                let err = unsafe {
                    let p = sqlite3_errmsg(raw);
                    if p.is_null() {
                        format!("sqlite readonly open failed ({rc})")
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
            let _ = sqlite3_busy_timeout(raw, 2000);
        }
        Ok(Self { raw })
    }

    /// Executes one or more semicolon-separated SQL statements.
    pub(crate) fn exec_batch(&self, sql: &str) -> Result<(), String> {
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

    /// Prepares a parameterized SQL statement bound to this connection.
    pub(crate) fn prepare(&self, sql: &str) -> Result<Stmt<'_>, String> {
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
            conn: self,
        })
    }

    /// Executes `f` inside an `IMMEDIATE` transaction, rolling back on error.
    pub(crate) fn in_transaction<T, F>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce() -> Result<T, String>,
    {
        self.exec_batch("BEGIN IMMEDIATE;")?;
        match f() {
            Ok(val) => {
                self.exec_batch("COMMIT;")?;
                Ok(val)
            }
            Err(err) => {
                let _ = self.exec_batch("ROLLBACK;");
                Err(err)
            }
        }
    }

    pub(crate) fn last_error(&self, rc: c_int) -> String {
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

impl Drop for Conn {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_close_v2(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

/// Prepared SQLite statement borrowed from a `Conn`.
pub(crate) struct Stmt<'a> {
    raw: *mut Sqlite3Stmt,
    conn: &'a Conn,
}

impl Stmt<'_> {
    pub(crate) fn reset(&mut self) -> Result<(), String> {
        let rc = unsafe { sqlite3_reset(self.raw) };
        if rc != SQLITE_OK {
            return Err(self.conn.last_error(rc));
        }
        let rc2 = unsafe { sqlite3_clear_bindings(self.raw) };
        if rc2 != SQLITE_OK {
            return Err(self.conn.last_error(rc2));
        }
        Ok(())
    }

    pub(crate) fn bind_str(&mut self, index: usize, value: &str) -> Result<(), String> {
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
            return Err(self.conn.last_error(rc));
        }
        Ok(())
    }

    pub(crate) fn bind_opt_str(&mut self, index: usize, value: Option<&str>) -> Result<(), String> {
        match value {
            Some(s) => self.bind_str(index, s),
            None => self.bind_null(index),
        }
    }

    pub(crate) fn bind_i64(&mut self, index: usize, value: i64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, index as c_int, value) };
        if rc != SQLITE_OK {
            return Err(self.conn.last_error(rc));
        }
        Ok(())
    }

    pub(crate) fn bind_opt_i64(&mut self, index: usize, value: Option<i64>) -> Result<(), String> {
        match value {
            Some(v) => self.bind_i64(index, v),
            None => self.bind_null(index),
        }
    }

    fn bind_null(&mut self, index: usize) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_null(self.raw, index as c_int) };
        if rc != SQLITE_OK {
            return Err(self.conn.last_error(rc));
        }
        Ok(())
    }

    pub(crate) fn step(&mut self) -> Result<bool, String> {
        let rc = unsafe { sqlite3_step(self.raw) };
        match rc {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            other => Err(self.conn.last_error(other)),
        }
    }

    pub(crate) fn text(&self, col: usize) -> Option<String> {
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

    pub(crate) fn i64(&self, col: usize) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col as c_int) }
    }

    pub(crate) fn f64(&self, col: usize) -> f64 {
        unsafe { sqlite3_column_double(self.raw, col as c_int) }
    }

    pub(crate) fn opt_i64(&self, col: usize) -> Option<i64> {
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

fn build_readonly_uri(path: &Path, immutable: bool) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    for b in raw.bytes() {
        match b {
            b'%' => encoded.push_str("%25"),
            b'?' => encoded.push_str("%3F"),
            b'#' => encoded.push_str("%23"),
            other => encoded.push(other as char),
        }
    }
    if immutable {
        encoded.push_str("?mode=ro&immutable=1");
    } else {
        encoded.push_str("?mode=ro");
    }
    encoded
}
