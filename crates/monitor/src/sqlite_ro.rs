//! Strictly read-only SQLite 3 wrapper backed by the system `libsqlite3`.
//!
//! Zero external crate dependencies and zero write APIs: every database handle
//! is opened with `SQLITE_OPEN_READONLY | SQLITE_OPEN_URI`, guaranteeing
//! non-interference with live OpenCode WAL writers.

use libc::{c_char, c_int, c_void};
use std::ffi::{CStr, CString};
use std::io;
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
const SQLITE_OPEN_URI: c_int = 0x0000_0040;
const SQLITE_OPEN_NOMUTEX: c_int = 0x0000_8000;

/// Special destructor telling SQLite to copy the bound text immediately.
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
    fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, i_col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, i_col: c_int) -> i64;
}

/// Strictly read-only handle to a SQLite database file.
#[derive(Debug)]
pub struct ReadOnlyDb {
    raw: *mut Sqlite3,
}

// Each `ReadOnlyDb` is owned exclusively by one thread/struct (no shared aliasing).
unsafe impl Send for ReadOnlyDb {}

impl ReadOnlyDb {
    /// Opens `path` strictly read-only (`mode=ro`). If the database sits in a
    /// read-only directory where SQLite cannot attach WAL `-shm`, retries with
    /// `mode=ro&immutable=1`.
    pub fn open(path: &Path) -> io::Result<Self> {
        // Verify existence and read permission up front for accurate `io::ErrorKind`.
        let _ = std::fs::File::open(path)?;

        let uri_ro = build_sqlite_uri(path, false);
        match open_uri(&uri_ro) {
            Ok(db) => {
                // Probe `sqlite_master` so a read-only directory WAL error is detected
                // right here and falls back cleanly to `immutable=1`.
                if db.prepare("SELECT 1 FROM sqlite_master LIMIT 1").is_ok() {
                    return Ok(db);
                }
                drop(db);
                let uri_imm = build_sqlite_uri(path, true);
                open_uri(&uri_imm)
            }
            Err(_) => {
                let uri_imm = build_sqlite_uri(path, true);
                open_uri(&uri_imm)
            }
        }
    }

    pub fn prepare<'a>(&'a self, sql: &str) -> io::Result<Stmt<'a>> {
        let c_sql = CString::new(sql)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "SQL contains NUL byte"))?;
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
            return Err(io::Error::other(self.last_error(rc)));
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

impl Drop for ReadOnlyDb {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_close_v2(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

pub struct Stmt<'a> {
    raw: *mut Sqlite3Stmt,
    db: &'a ReadOnlyDb,
}

impl<'a> Stmt<'a> {
    /// Binds a UTF-8 string to 1-based parameter `index`.
    pub fn bind_str(&mut self, index: usize, value: &str) -> io::Result<()> {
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
            return Err(io::Error::other(self.db.last_error(rc)));
        }
        Ok(())
    }

    /// Binds a 64-bit integer to 1-based parameter `index`.
    pub fn bind_i64(&mut self, index: usize, value: i64) -> io::Result<()> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, index as c_int, value) };
        if rc != SQLITE_OK {
            return Err(io::Error::other(self.db.last_error(rc)));
        }
        Ok(())
    }

    /// Advances to the next row; returns `Ok(true)` for a row, `Ok(false)` when done.
    pub fn step(&mut self) -> io::Result<bool> {
        let rc = unsafe { sqlite3_step(self.raw) };
        match rc {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            other => Err(io::Error::other(self.db.last_error(other))),
        }
    }

    /// Reads 0-based column `col` as an optional UTF-8 string (`None` when SQL `NULL`).
    pub fn text(&self, col: usize) -> Option<String> {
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

    /// Reads 0-based column `col` as an optional `i64` (`None` when SQL `NULL`).
    pub fn opt_i64(&self, col: usize) -> Option<i64> {
        let c = col as c_int;
        let ty = unsafe { sqlite3_column_type(self.raw, c) };
        if ty == SQLITE_NULL {
            return None;
        }
        Some(unsafe { sqlite3_column_int64(self.raw, c) })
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

fn open_uri(uri: &str) -> io::Result<ReadOnlyDb> {
    let c_uri = CString::new(uri)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "DB path contains NUL byte"))?;
    let mut raw: *mut Sqlite3 = ptr::null_mut();
    let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOMUTEX;
    let rc = unsafe { sqlite3_open_v2(c_uri.as_ptr(), &mut raw, flags, ptr::null()) };
    if rc != SQLITE_OK || raw.is_null() {
        let msg = if raw.is_null() {
            format!("sqlite open failed ({rc})")
        } else {
            let m = unsafe {
                let p = sqlite3_errmsg(raw);
                if p.is_null() {
                    format!("sqlite open failed ({rc})")
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            unsafe {
                let _ = sqlite3_close_v2(raw);
            }
            m
        };
        return Err(io::Error::other(msg));
    }
    let _ = unsafe { sqlite3_busy_timeout(raw, 200) };
    let _ = ptr::null::<c_void>();
    Ok(ReadOnlyDb { raw })
}

fn build_sqlite_uri(path: &Path, immutable: bool) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3f"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    if immutable {
        encoded.push_str("?mode=ro&immutable=1");
    } else {
        encoded.push_str("?mode=ro");
    }
    encoded
}
