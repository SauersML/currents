//! What a store does, counted, for tests that say how much work something may be: a number of statements or flushes is the
//! same on every machine, a time isn't.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use rusqlite::{ffi, Connection};

#[derive(Default)]
pub struct Counts {
    statements: AtomicU64,
    steps: AtomicU64,
    commits: AtomicU64,
    notes: AtomicU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    /// Statements begun, without those of triggers.
    pub statements: u64,
    /// Steps of SQLite's machine, some for each row and index entry it looks at.
    pub steps: u64,
    /// Writes that waited for the disk.
    pub flushes: u64,
}

impl Counts {
    /// What F makes the store do, and what F gives.
    pub fn of<T>(&self, f: impl FnOnce() -> T) -> (Work, T) {
        let now = || (self.statements.load(Relaxed), self.steps.load(Relaxed), self.commits.load(Relaxed) - self.notes.load(Relaxed));
        let a = now();
        let out = f();
        let b = now();
        (Work { statements: b.0 - a.0, steps: b.1 - a.1, flushes: b.2 - a.2 }, out)
    }

    /// The next write is a note (`Store::note`), if it writes at all: COMMITS is what there was before it.
    pub fn commits(&self) -> u64 {
        self.commits.load(Relaxed)
    }

    pub fn noted(&self, before: u64) {
        self.notes.fetch_add(self.commits() - before, Relaxed);
    }

    pub fn watch(&'static self, db: &Connection) {
        let me = std::ptr::from_ref(self).cast_mut().cast::<c_void>();
        // SAFETY: the connection is open, and what the hooks are given lives as long as the program.
        unsafe {
            ffi::sqlite3_trace_v2(db.handle(), (ffi::SQLITE_TRACE_STMT | ffi::SQLITE_TRACE_PROFILE) as c_uint, Some(traced), me);
            ffi::sqlite3_wal_hook(db.handle(), Some(wrote), me);
        }
    }
}

unsafe extern "C" fn traced(what: c_uint, me: *mut c_void, statement: *mut c_void, text: *mut c_void) -> c_int {
    // SAFETY: SQLite hands over what `watch` gave it, the statement at hand, and its text.
    unsafe {
        let me = &*me.cast::<Counts>();
        if what == ffi::SQLITE_TRACE_STMT as c_uint {
            if !CStr::from_ptr(text.cast::<c_char>()).to_bytes().starts_with(b"--") { me.statements.fetch_add(1, Relaxed); }
        } else {
            let steps = ffi::sqlite3_stmt_status(statement.cast(), ffi::SQLITE_STMTSTATUS_VM_STEP, 1);
            me.steps.fetch_add(steps as u64, Relaxed);
        }
    }
    0
}

/// After each commit that wrote. It has taken the place of SQLite's own checkpoints, so it does them as SQLite would.
unsafe extern "C" fn wrote(me: *mut c_void, db: *mut ffi::sqlite3, name: *const c_char, pages: c_int) -> c_int {
    // SAFETY: as for `traced`.
    unsafe {
        (*me.cast::<Counts>()).commits.fetch_add(1, Relaxed);
        if pages >= 1000 { ffi::sqlite3_wal_checkpoint(db, name); }
    }
    ffi::SQLITE_OK
}
