//! Resource caps for every `check-tests-pass` coverage run (owner rule, 2026-10-28): 4 CPU
//! cores and 6 GB RAM for the whole `cargo llvm-cov` process tree. The memory cap is what the
//! instrumented `bot` build needs (1 GB crashed rustc, exit 0xc0000409; 4 GB still failed two
//! `rule_check` tests that spawn `git`, owner raised it to 6 GB the same day). The core cap
//! went 1 -> 4 the same day (owner): at one core a `bot` commit spent ~10 min in the gate for
//! ~65 s of build plus 22 s of tests. Windows: the child joins a job object with a 6 GB
//! process/job memory cap, a hard 4-core CPU-rate cap and KILL_ON_JOB_CLOSE. Unix:
//! `RLIMIT_AS` = 6 GB and a 4-CPU affinity mask via `pre_exec`. The child env also pins
//! `CARGO_BUILD_JOBS` to 1 and `RUST_TEST_THREADS` to 4 (`BUILD_JOBS`, `CORES`) so the build and
//! the test harness use the cores the cap allows without blowing the memory cap.

use std::process::{Command, Output};

/// Cores the coverage run may use (owner 2026-10-28: 1 core -> 4, memory cap unchanged).
pub const CORES: u32 = 4;

/// Build jobs: 1. Four instrumented `rustc` processes on `bot` at once exceeded the 6 GB job
/// cap and rustc died with 0xc0000409 (2026-10-28); by 2026-10-31 two did too: `bot` grew and
/// its lib + test-target rustc peaked at 11.9 GB commit together (every `bot` commit failed the
/// gate, idle machine). One job peaked at 8.8 GB commit and passed: `bot` 3047/3047 in 327 s.
/// Tests use [`CORES`] threads.
const BUILD_JOBS: u32 = 1;

/// 6 GB in bytes (owner 2026-10-28: 1 GB crashed rustc on `bot`, 4 GB still failed two
/// `rule_check` tests that spawn `git`).
const MEMORY_CAP: u64 = 6 * 1024 * 1024 * 1024;

/// Runs the command with the caps; the child's whole process tree is bounded.
pub fn run(cmd: &mut Command) -> Result<Output, String> {
    cap_env(cmd);
    #[cfg(windows)]
    {
        windows_imp::run(cmd)
    }
    #[cfg(unix)]
    {
        unix_imp::run(cmd)
    }
    #[cfg(not(any(windows, unix)))]
    {
        cmd.output().map_err(|e| format!("cannot run cargo: {e}"))
    }
}

/// Env caps applied to every capped run: [`BUILD_JOBS`] build jobs, [`CORES`] test threads,
/// one codegen unit. CGU=1 matters for the gate's verdict: with the default 16+ CGUs the same
/// function lands in several codegen units, and every uncalled duplicate counts as an
/// uncovered function/region in the per-file summary — `bot`'s lifecycle.rs read 63.6%
/// functions while its tests ran green (16 records for one `on_message`, most count 0).
/// One CGU gives one record per function (owner 2026-10-29: "เขียน test เพิ่มสิ" — the tests
/// were already there; the report lied).
fn cap_env(cmd: &mut Command) {
    cmd.env("CARGO_BUILD_JOBS", BUILD_JOBS.to_string());
    cmd.env("RUST_TEST_THREADS", CORES.to_string());
    cmd.env("CARGO_BUILD_CODEGEN_UNITS", "1");
}

/// The CPU-rate value Windows expects for [`CORES`] cores: percent of all logical processors
/// times 100 (`10000` = everything this machine has).
fn cpu_rate_for(cores_allowed: u32) -> u32 {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
        .max(1);
    (10_000u32.saturating_mul(cores_allowed) / cores).clamp(1, 10_000)
}

#[cfg(windows)]
mod windows_imp {
    use super::{CORES, MEMORY_CAP, cap_env, cpu_rate_for};
    use std::process::{Command, Output, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
        JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    /// Spawns the child, assigns it to a capped job object, waits for it. The job handle
    /// stays open until the child exits: `KILL_ON_JOB_CLOSE` would kill the measurement
    /// the moment the handle closed. Output is captured: `wait_with_output` only reads
    /// streams the command piped, so they are set here explicitly.
    pub(super) fn run(cmd: &mut Command) -> Result<Output, String> {
        cap_env(cmd);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        let child = cmd.spawn().map_err(|e| format!("cannot run cargo: {e}"))?;
        let job = assign_limits(child.id())?;
        let out = child
            .wait_with_output()
            .map_err(|e| format!("cargo failed: {e}"));
        // SAFETY: the job handle is valid until this close, which also kills any leftover
        // child of the capped tree.
        unsafe { CloseHandle(job) };
        out
    }

    fn assign_limits(pid: u32) -> Result<HANDLE, String> {
        // SAFETY: creates a job object, sets the owner's caps (4 cores, 6 GB) and assigns the
        // child process; on every error path the job handle is closed before returning.
        unsafe {
            let job: HANDLE = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job.is_null() {
                return Err("cannot create job object".to_string());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_JOB_MEMORY
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            info.ProcessMemoryLimit = MEMORY_CAP as usize;
            info.JobMemoryLimit = MEMORY_CAP as usize;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                CloseHandle(job);
                return Err("cannot set job memory cap".to_string());
            }
            let mut cpu: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
            cpu.ControlFlags =
                JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            cpu.Anonymous.CpuRate = cpu_rate_for(CORES);
            if SetInformationJobObject(
                job,
                JobObjectCpuRateControlInformation,
                &cpu as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&cpu) as u32,
            ) == 0
            {
                CloseHandle(job);
                return Err("cannot set job cpu cap".to_string());
            }
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                CloseHandle(job);
                return Err("cannot open the cargo process for the job object".to_string());
            }
            if AssignProcessToJobObject(job, process) == 0 {
                CloseHandle(process);
                CloseHandle(job);
                return Err("cannot assign the cargo process to the job object".to_string());
            }
            CloseHandle(process);
            Ok(job)
        }
    }
}

#[cfg(unix)]
mod unix_imp {
    use super::{CORES, MEMORY_CAP, cap_env};
    use std::process::{Command, Output};

    /// Spawns the child with a 6 GB address-space limit and a [`CORES`]-CPU affinity mask
    /// (`pre_exec` runs between fork and exec).
    pub(super) fn run(cmd: &mut Command) -> Result<Output, String> {
        use std::os::unix::process::CommandExt;
        cap_env(cmd);
        // The mask for the allowed cores, clipped to this machine's cores.
        let machine = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1)
            .max(1);
        let allowed = CORES.min(machine);
        let mut mask = 0u64;
        for cpu in 0..allowed {
            mask |= 1u64 << cpu;
        }
        // SAFETY: the closure only calls setrlimit/sched_setaffinity, no allocation.
        unsafe {
            cmd.pre_exec(move || {
                let limit = libc::rlimit {
                    rlim_cur: MEMORY_CAP,
                    rlim_max: MEMORY_CAP,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut set: libc::cpu_set_t = std::mem::zeroed();
                set.__bits[0] = mask as _;
                if libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.output().map_err(|e| format!("cannot run cargo: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_runs_pin_the_allowed_cores() {
        let mut cmd = Command::new("cargo");
        cap_env(&mut cmd);
        let envs: Vec<(String, String)> = cmd
            .get_envs()
            .filter_map(|(k, v)| {
                v.map(|v| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect();
        assert_eq!(
            envs,
            // get_envs yields keys sorted, not in set order.
            vec![
                ("CARGO_BUILD_CODEGEN_UNITS".to_string(), "1".to_string()),
                ("CARGO_BUILD_JOBS".to_string(), BUILD_JOBS.to_string()),
                ("RUST_TEST_THREADS".to_string(), CORES.to_string())
            ]
        );
    }

    #[test]
    fn cpu_rate_is_the_allowed_cores_of_this_machine() {
        let cores = std::thread::available_parallelism().unwrap().get() as u32;
        let expected = (10_000u32.saturating_mul(CORES) / cores).clamp(1, 10_000);
        assert_eq!(cpu_rate_for(CORES), expected);
        assert!(cpu_rate_for(CORES) >= 1 && cpu_rate_for(CORES) <= 10000);
        assert_eq!(cpu_rate_for(1), (10_000 / cores).max(1));
    }

    #[cfg(windows)]
    #[test]
    fn capped_child_output_is_captured() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo", "hello"]);
        let out = run(&mut cmd).unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("hello"),
            "stdout={stdout:?} stderr={:?} status={:?}",
            out.stderr,
            out.status
        );
        assert!(out.status.success());
    }

    #[cfg(windows)]
    #[test]
    fn capped_child_failing_child_reports_its_code() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "/b", "7"]);
        let out = run(&mut cmd).unwrap();
        assert_eq!(out.status.code(), Some(7));
    }
}
