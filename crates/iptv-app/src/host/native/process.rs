//! The process clock and profiling hooks of the native hosts.
use std::time::Duration;

/// Whether `configure_allocator` should cap glibc malloc arenas given the
/// process's `MALLOC_ARENA_MAX` value.
#[cfg(any(all(target_os = "linux", target_env = "gnu"), test))]
fn should_cap_malloc_arenas(env_val: Option<&std::ffi::OsStr>) -> bool {
    env_val.is_none_or(|v| v.is_empty())
}

/// On Linux glibc, cap the number of malloc arenas to 2 before worker threads
/// start (unless the user explicitly set `MALLOC_ARENA_MAX`), preventing glibc
/// from creating dozens of 64 MiB per-thread arenas that retain freed pages.
pub fn configure_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if should_cap_malloc_arenas(std::env::var_os("MALLOC_ARENA_MAX").as_deref()) {
        // SAFETY: `mallopt` with `M_ARENA_MAX` and a positive count is safe
        // before worker threads start and only bounds future glibc arena creation.
        unsafe {
            let _ = libc::mallopt(libc::M_ARENA_MAX, 2);
        }
    }
}

/// Ask the platform allocator to return free heap pages to the OS after large
/// transient bursts such as playlist or EPG imports.
///
/// Runs on a background thread so glibc arena locking and
/// `madvise(MADV_DONTNEED)` syscalls never stall UI frames. Concurrent calls
/// while a trim is already in flight are coalesced.
pub(crate) fn trim_unused_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static TRIM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
        if TRIM_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("iptv-heap-trim".into())
            .spawn(|| {
                struct Reset;
                impl Drop for Reset {
                    fn drop(&mut self) {
                        TRIM_IN_FLIGHT.store(false, Ordering::Release);
                    }
                }
                let _reset = Reset;
                // SAFETY: `malloc_trim(0)` has no preconditions and releases
                // free pages from glibc arenas back to the kernel.
                unsafe {
                    let _ = libc::malloc_trim(0);
                }
            });
        if spawned.is_err() {
            TRIM_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
}

/// With `adb shell setprop debug.iptvrs.profile 1`: logs where the app's
/// library is loaded, for symbolizing a simpleperf profile of a cold
/// start (simpleperf can miss the mapping of a library loaded from the
/// APK before it attached).
pub(crate) fn log_library_base() {
    #[cfg(target_os = "android")]
    {
        let mut value = [0 as libc::c_char; 92];
        // SAFETY: a NUL-terminated name and a buffer of PROP_VALUE_MAX bytes.
        let n = unsafe {
            libc::__system_property_get(c"debug.iptvrs.profile".as_ptr(), value.as_mut_ptr())
        };
        if n <= 0 || value[0] != b'1' as libc::c_char {
            return;
        }
        // SAFETY: an all-zero Dl_info is valid; dladdr fills it.
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        // SAFETY: the address of a function of this library.
        if unsafe { libc::dladdr(log_library_base as *const libc::c_void, &mut info) } != 0 {
            log::info!("iptv startup: library at {:p}", info.dli_fbase);
        }
    }
}

/// The process's age: now on the boot clock less its start time
/// (`/proc/self/stat` field 22, in clock ticks since boot).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn process_age() -> Option<Duration> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let ticks = start_ticks(&stat)?;
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = u64::try_from(hz).ok().filter(|&h| h > 0)?;
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid timespec to write.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return None;
    }
    let now = Duration::new(u64::try_from(now.tv_sec).ok()?, now.tv_nsec as u32);
    now.checked_sub(Duration::from_millis(ticks * 1000 / hz))
}

/// Field 22 of a `/proc/<pid>/stat` line (after the command in
/// parentheses, which may hold spaces and parentheses itself).
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn start_ticks(stat: &str) -> Option<u64> {
    let after = &stat[stat.rfind(')')? + 1..];
    // Fields 3.. follow; the start time is the 20th of them.
    after.split_whitespace().nth(19)?.parse().ok()
}

/// The process's start is not known here: startup marks count from the
/// first one.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(crate) fn process_age() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_time_is_field_22() {
        let stat = "1234 (a (b) c) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 99";
        assert_eq!(start_ticks(stat), Some(4242));
        assert_eq!(start_ticks("1 (x) S 1"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn the_process_is_younger_than_a_day() {
        let age = process_age().expect("this process's age");
        assert!(age < Duration::from_secs(86_400), "{age:?}");
    }

    #[test]
    fn malloc_arena_cap_respects_explicit_env_override() {
        use std::ffi::OsStr;
        assert!(should_cap_malloc_arenas(None));
        assert!(should_cap_malloc_arenas(Some(OsStr::new(""))));
        assert!(!should_cap_malloc_arenas(Some(OsStr::new("4"))));
    }

    #[test]
    fn allocator_helpers_are_safe_to_call() {
        const CHILD: &str = "IPTV_ALLOCATOR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            configure_allocator();
            trim_unused_heap();
            return;
        }
        // Run `configure_allocator` in an isolated single-threaded child
        // process so `mallopt` is not invoked while libtest worker threads
        // are active and cannot mutate the parent test runner's arena cap.
        for env_val in [None, Some("4")] {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "host::native::process::tests::allocator_helpers_are_safe_to_call",
                "--test-threads=1",
            ])
            .env(CHILD, "1");
            match env_val {
                Some(val) => {
                    cmd.env("MALLOC_ARENA_MAX", val);
                }
                None => {
                    cmd.env_remove("MALLOC_ARENA_MAX");
                }
            }
            let output = cmd.output().expect("spawn allocator helper child");
            assert!(
                output.status.success(),
                "child failed for MALLOC_ARENA_MAX={env_val:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
