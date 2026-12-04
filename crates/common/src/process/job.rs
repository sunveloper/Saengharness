//! A Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: every pid
//! assigned to it dies when the handle closes: on `JobObject::kill`, on drop,
//! or by the OS on any exit that skips drops (crash, termination,
//! `std::process::exit`).
//!
//! A job can hold each CLI *child* assigned after spawn; the job then
//! reaps that child's own descendants too. [`join_bot_job`] goes further: the bot joins one job
//! itself at start, so every process it ever spawns inherits that job and dies with it;
//! [`release_bot_job`] lets a self-restart successor outlive it.

/// Join this process to the bot job: kill-on-close + breakaway allowed, nested under any job
/// this process already sits in. Every descendant spawned later inherits it and dies when this
/// process ends, however it ends (crash, Task Manager, `taskkill /F`); the OS closes the handle.
/// INFO `process: bot job joined`, else WARN `process: bot job skipped` and `false`. Once per
/// process; a second call returns `true` without a new job. Off Windows: `false`.
pub fn join_bot_job() -> bool {
    #[cfg(windows)]
    {
        win::join_bot_job()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Before a self-restart spawns its successor: terminate every other process in the bot job
/// and clear kill-on-close, so a successor born inside the job (an outer job that forbids
/// breakaway, as the installed bot's does) outlives this process. Returns the pids terminated;
/// INFO `process: bot job released`. No bot job: empty, nothing done.
pub fn release_bot_job() -> Vec<u32> {
    #[cfg(windows)]
    {
        win::release_bot_job()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Owns the job handle; dropping (or [`JobObject::kill`]) closes it, which
/// kills everything still assigned.
pub struct JobObject {
    #[cfg(windows)]
    handle: win::Handle,
}

impl JobObject {
    /// Create the kill-on-close job. Logs at debug and yields an inert handle
    /// on failure (creation failure never aborts startup).
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            Self {
                handle: win::create(),
            }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }

    /// Assign a spawned child `pid` to the job. Best-effort (debug log on
    /// failure). No-op off Windows (unverified).
    pub fn assign(&self, pid: u32) {
        #[cfg(windows)]
        win::assign(&self.handle, pid);
        #[cfg(not(windows))]
        let _ = pid; // silent-ok: non-Windows no-op; the pid is unused
    }

    /// Close the handle now, killing every assigned pid. Idempotent.
    pub fn kill(&mut self) {
        #[cfg(windows)]
        win::close(&mut self.handle);
    }
}

impl Default for JobObject {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        TerminateProcess,
    };

    /// The bot job's handle (an integer: `HANDLE` is not `Sync`), set once by `join_bot_job`;
    /// never closed, so it lives until the process ends.
    static BOT_JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

    /// A non-`Send` wrapper so a stray job handle is not shared across threads.
    pub(super) struct Handle(HANDLE);

    pub(super) fn create() -> Handle {
        create_with(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    pub(super) fn join_bot_job() -> bool {
        if BOT_JOB.get().is_some() {
            return true;
        }
        // SAFETY: IsProcessInJob on the current process's pseudo handle; the new job handle
        // is null-checked, closed on a failed assign, else kept for the process's life.
        unsafe {
            let me = GetCurrentProcess();
            let mut nested = 0;
            IsProcessInJob(me, core::ptr::null_mut(), &mut nested);
            // The job we were born in: kill-on-close there ends the bot when its owner (the
            // installer's terminal, say) closes; no breakaway means no restart escapes it.
            let mut outer: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            let outer_flags = (nested != 0
                && QueryInformationJobObject(
                    core::ptr::null_mut(),
                    JobObjectExtendedLimitInformation,
                    (&raw mut outer).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    core::ptr::null_mut(),
                ) != 0)
                .then_some(outer.BasicLimitInformation.LimitFlags);
            let mut job =
                create_with(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
            if job.0.is_null() {
                tracing::warn!(reason = "job not created", "process: bot job skipped");
                return false;
            }
            if AssignProcessToJobObject(job.0, me) == 0 {
                tracing::warn!(
                    reason = "AssignProcessToJobObject failed",
                    "process: bot job skipped"
                );
                close(&mut job);
                return false;
            }
            let handle = core::mem::replace(&mut job.0, core::ptr::null_mut());
            if BOT_JOB.set(handle as usize).is_err() {
                // A racing first call won; this second job holds only us and stays open.
                return true;
            }
            tracing::info!(
                nested = nested != 0,
                outer_kill_on_close =
                    ?outer_flags.map(|f| f & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0),
                outer_breakaway = ?outer_flags.map(|f| f & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0),
                "process: bot job joined"
            );
            true
        }
    }

    pub(super) fn release_bot_job() -> Vec<u32> {
        let Some(&handle) = BOT_JOB.get() else {
            return Vec::new();
        };
        let job = handle as HANDLE;
        let mut killed = Vec::new();
        // SAFETY: the pid list is read into a u64-aligned buffer big enough for the header
        // plus `CAP` pids, its size passed; each process handle is null-checked and closed;
        // the limit struct is zeroed with only breakaway set (kill-on-close cleared).
        unsafe {
            const CAP: usize = 4096;
            let header = core::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let bytes = header + CAP * core::mem::size_of::<usize>();
            let mut buffer = vec![0u64; bytes.div_ceil(8)];
            let list = buffer
                .as_mut_ptr()
                .cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let read = QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                list.cast(),
                (buffer.len() * 8) as u32,
                core::ptr::null_mut(),
            );
            let me = GetCurrentProcessId() as usize;
            if read != 0 {
                let count = (*list).NumberOfProcessIdsInList as usize;
                let pids = (&raw const (*list).ProcessIdList).cast::<usize>();
                for index in 0..count {
                    let pid = *pids.add(index);
                    if pid == me {
                        continue;
                    }
                    let proc = OpenProcess(PROCESS_TERMINATE, 0, pid as u32);
                    if proc.is_null() {
                        continue;
                    }
                    if TerminateProcess(proc, 1) != 0 {
                        killed.push(pid as u32);
                    }
                    CloseHandle(proc);
                }
            } else {
                tracing::warn!(
                    reason = "pid list unreadable",
                    "process: bot job members not killed"
                );
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let cleared = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0;
            if !cleared {
                tracing::warn!(
                    reason = "kill-on-close not cleared",
                    "process: bot job release failed"
                );
            }
            tracing::info!(killed = killed.len(), cleared, "process: bot job released");
        }
        killed
    }

    fn create_with(flags: u32) -> Handle {
        // SAFETY: CreateJobObjectW with null attrs/name; the handle is checked
        // for null before use and the limit struct is zeroed with only `flags` set.
        unsafe {
            let h = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if h.is_null() {
                tracing::warn!(
                    reason = "CreateJobObjectW failed",
                    "process: job object skipped"
                );
                return Handle(core::ptr::null_mut());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = flags;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                tracing::warn!(
                    reason = "kill-on-close not set",
                    "process: job object skipped"
                );
                CloseHandle(h);
                return Handle(core::ptr::null_mut());
            }
            Handle(h)
        }
    }

    pub(super) fn assign(job: &Handle, pid: u32) {
        if job.0.is_null() {
            return;
        }
        // SAFETY: OpenProcess is null-checked; the process handle is assigned
        // then closed. The job handle outlives this call.
        unsafe {
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                tracing::warn!(
                    pid,
                    reason = "OpenProcess failed",
                    "process: job assign skipped"
                );
                return;
            }
            if AssignProcessToJobObject(job.0, proc) == 0 {
                tracing::warn!(
                    pid,
                    reason = "AssignProcessToJobObject failed",
                    "process: job assign skipped"
                );
            }
            CloseHandle(proc);
        }
    }

    pub(super) fn close(job: &mut Handle) {
        if job.0.is_null() {
            return;
        }
        let h = core::mem::replace(&mut job.0, core::ptr::null_mut());
        // SAFETY: we own `h`, took it out of the wrapper so it is closed once;
        // closing a kill-on-close job terminates every assigned pid.
        unsafe {
            CloseHandle(h);
        }
    }
}
