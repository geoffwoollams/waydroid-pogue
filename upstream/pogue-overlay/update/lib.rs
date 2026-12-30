//! pogue_update.h for Rust, which says what this does.

use std::ffi::{c_char, c_int, CString};
use std::ptr::null;

#[repr(C)]
struct PogueUpdate {
    name: *const c_char,
    version: *const c_char,
    program: *const c_char,
    ask: *const c_char,
    sums: *const c_char,
    list: *const c_char,
}

extern "C" {
    fn pogue_update(update: *const PogueUpdate) -> c_int;
}

/// `name`: the runner. `version`: the release this program is of. The exit status.
pub fn update(name: &str, version: &str) -> i32 {
    let text = |t: &str| CString::new(t).expect("a name without a 0");
    let (name, version) = (text(name), text(version));
    unsafe { pogue_update(&PogueUpdate { name: name.as_ptr(), version: version.as_ptr(), program: null(), ask: null(), sums: null(), list: null() }) }
}
