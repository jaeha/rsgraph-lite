//! C interface; the contract is documented in `include/rsgraph.h`.

use rsgraph::{Database, Params};
use serde_json::Value as Json;
use std::ffi::{CStr, CString, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

type Res<T> = Result<T, String>;

unsafe fn text<'a>(p: *const c_char, what: &str) -> Res<&'a str> {
    if p.is_null() {
        return Err(format!("{what} is NULL"));
    }
    unsafe { CStr::from_ptr(p) }.to_str().map_err(|_| format!("{what} is not valid UTF-8"))
}

/// Stores an owned C string in `*out` if the caller wants it.
unsafe fn give(out: *mut *mut c_char, s: String) {
    if !out.is_null() {
        let s = CString::new(s.replace('\0', "\u{fffd}")).unwrap_or_default();
        unsafe { *out = s.into_raw() };
    }
}

/// Runs `f`, turning errors and panics into an error code. Unwinding into C is not allowed.
unsafe fn guard(error: *mut *mut c_char, f: impl FnOnce() -> Res<()>) -> c_int {
    if !error.is_null() {
        unsafe { *error = ptr::null_mut() };
    }
    match catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("Internal error".into())) {
        Ok(()) => 0,
        Err(e) => {
            unsafe { give(error, e) };
            1
        }
    }
}

/// # Safety
/// `path` must be NULL or a C string; `db` must be writable; `error` must be NULL or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rsgraph_open(
    path: *const c_char,
    db: *mut *mut Database,
    error: *mut *mut c_char,
) -> c_int {
    unsafe {
        guard(error, || {
            if db.is_null() {
                return Err("db is NULL".into());
            }
            *db = ptr::null_mut();
            let opened = if path.is_null() {
                Database::open_in_memory()
            } else {
                Database::open(text(path, "path")?).map_err(|e| e.to_string())?
            };
            *db = Box::into_raw(Box::new(opened));
            Ok(())
        })
    }
}

/// # Safety
/// `db` must come from `rsgraph_open`; strings must be C strings; outputs NULL or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rsgraph_exec(
    db: *mut Database,
    cypher: *const c_char,
    params_json: *const c_char,
    result_json: *mut *mut c_char,
    error: *mut *mut c_char,
) -> c_int {
    unsafe {
        if !result_json.is_null() {
            *result_json = ptr::null_mut();
        }
        guard(error, || {
            let db = db.as_ref().ok_or("db is NULL")?;
            let params = if params_json.is_null() {
                Params::new()
            } else {
                parse_params(text(params_json, "params_json")?)?
            };
            let r = db.execute_with(text(cypher, "cypher")?, params).map_err(|e| e.to_string())?;
            if !result_json.is_null() {
                give(result_json, rsgraph_json::result(&r).to_string());
            }
            Ok(())
        })
    }
}

/// # Safety
/// `db` must be NULL or come from `rsgraph_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rsgraph_interrupt(db: *mut Database) {
    if let Some(db) = unsafe { db.as_ref() } {
        db.interrupt();
    }
}

/// # Safety
/// `string` must be NULL or come from this library, and is invalid afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rsgraph_free(string: *mut c_char) {
    if !string.is_null() {
        drop(unsafe { CString::from_raw(string) });
    }
}

/// # Safety
/// `db` must be NULL or come from `rsgraph_open`, and is invalid afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rsgraph_close(db: *mut Database) {
    if !db.is_null() {
        drop(unsafe { Box::from_raw(db) });
    }
}

fn parse_params(s: &str) -> Res<Params> {
    match serde_json::from_str(s) {
        Ok(j @ Json::Object(_)) => rsgraph_json::params(j),
        Ok(_) => Err("params_json must be a JSON object".into()),
        Err(e) => Err(format!("params_json: {e}")),
    }
}
