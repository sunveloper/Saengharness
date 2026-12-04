//! This process's resident memory and CPU time (`rss_mb`, `process_time`).
//! A metric never fails the caller: unreadable = 0.

/// Resident set (Windows working set) in MB; 0.0 when unreadable.
#[cfg(windows)]
pub fn rss_mb() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: zeroed POD out-struct sized by `cb`; the pseudo handle needs no close.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        counters.cb = cb;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) == 0 {
            return 0.0;
        }
        counters.WorkingSetSize as f64 / (1024.0 * 1024.0)
    }
}

/// Resident set in MB (`/proc/self/status` `VmRSS`); 0.0 when unreadable.
#[cfg(not(windows))]
pub fn rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .and_then(|rest| rest.split_whitespace().next()?.parse::<f64>().ok())
        })
        .map_or(0.0, |kb| kb / 1024.0)
}

/// User + kernel CPU seconds this process used so far; 0.0 when unreadable.
#[cfg(windows)]
pub fn cpu_time_s() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // SAFETY: four out FILETIMEs; the pseudo handle needs no close.
    unsafe {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        if GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        ) == 0
        {
            return 0.0;
        }
        // FILETIME counts 100 ns.
        (ticks(kernel) + ticks(user)) as f64 / 10_000_000.0
    }
}

/// ponytail: no CPU time off Windows (the bot ships on Windows); add `getrusage` if needed.
#[cfg(not(windows))]
pub fn cpu_time_s() -> f64 {
    0.0
}
