//! macOS: physical footprint (what Activity Monitor shows) and process responsibility.
#![allow(unsafe_code)] // FFI to libproc / libquarantine; each call is documented below.

use std::ffi::{CStr, c_int, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    // libproc (part of libSystem): fills a rusage_info_vN struct for `pid`.
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
}

/// Physical footprint in bytes, or None if the process is gone / not accessible.
pub fn phys_footprint(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let buf: *mut c_void = info.as_mut_ptr().cast();
    // SAFETY: `buf` points to a properly sized, writable rusage_info_v4 and the flavor matches it.
    // reason: required FFI (libproc/dlsym), audited with SAFETY notes. review-by: 2027-06-01
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let rc = unsafe { proc_pid_rusage(pid as c_int, libc::RUSAGE_INFO_V4, buf) };
    if rc != 0 {
        return None;
    }
    // SAFETY: proc_pid_rusage returned 0, so the struct was fully initialized.
    // reason: required FFI (libproc/dlsym), audited with SAFETY notes. review-by: 2027-06-01
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    Some(unsafe { info.assume_init() }.ri_phys_footprint)
}

type ResponsibleFn = unsafe extern "C" fn(c_int) -> c_int;

/// `responsibility_get_pid_responsible_for_pid` is private API; resolve it at runtime
/// and fall back to the attribution heuristic when it is unavailable.
fn responsible_fn() -> Option<ResponsibleFn> {
    static FN: OnceLock<Option<usize>> = OnceLock::new();
    let addr = *FN.get_or_init(|| {
        const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
        let name: &CStr = c"responsibility_get_pid_responsible_for_pid";
        // SAFETY: dlsym with RTLD_DEFAULT and a NUL-terminated name has no other preconditions.
        // reason: required FFI (libproc/dlsym), audited with SAFETY notes. review-by: 2027-06-01
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let ptr = unsafe { libc::dlsym(RTLD_DEFAULT, name.as_ptr()) };
        (!ptr.is_null()).then_some(ptr as usize)
    });
    // SAFETY: the symbol has the C signature `pid_t f(pid_t)`.
    // reason: required FFI (libproc/dlsym), audited with SAFETY notes. review-by: 2027-06-01
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    addr.map(|a| unsafe { std::mem::transmute::<usize, ResponsibleFn>(a) })
}

pub fn responsible_pid(pid: u32) -> Option<u32> {
    let f = responsible_fn()?;
    // SAFETY: plain integer in/out call.
    // reason: required FFI (libproc/dlsym), audited with SAFETY notes. review-by: 2027-06-01
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let r = unsafe { f(pid as c_int) };
    (r > 0).then_some(r as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_of_current_process_is_positive() {
        assert!(phys_footprint(std::process::id()).unwrap() > 0);
    }

    #[test]
    fn current_process_has_a_responsible_pid_when_api_exists() {
        if responsible_fn().is_some() {
            assert!(responsible_pid(std::process::id()).is_some());
        }
    }
}
