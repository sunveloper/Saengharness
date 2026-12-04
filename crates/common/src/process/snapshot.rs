//! Process census and the pure tree/survivor set logic (OS-independent).

use std::collections::{HashMap, HashSet};

/// One process in a snapshot. `image` is the lowercased exe basename
/// (`cmd.exe`); `created` is a Win32 FILETIME (100 ns ticks since 1601) or 0
/// when unknown. [`process_snapshot`] fills it per pid (0 when the open is
/// denied); [`tree_pids`] needs it to trust a parent edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    /// Process id.
    pub pid: u32,
    /// Parent process id (as reported by the snapshot; may be stale/reused).
    pub ppid: u32,
    /// Lowercased executable basename, e.g. `cmd.exe`.
    pub image: String,
    /// Creation time (FILETIME ticks), or 0 if not captured.
    pub created: u64,
}

impl ProcEntry {
    /// Construct an entry from `(pid, ppid, image)`; `created`
    /// is 0. `image` is lowercased.
    pub fn new(pid: u32, ppid: u32, image: &str) -> Self {
        Self {
            pid,
            ppid,
            image: image.to_ascii_lowercase(),
            created: 0,
        }
    }

    /// Set the creation time (FILETIME ticks), builder-style.
    pub fn with_created(mut self, created: u64) -> Self {
        self.created = created;
        self
    }
}

/// Every pid in the tree rooted at `root` (root always included), following
/// only trustworthy parent links ([`edge_ok`]). Includes a
/// pid-reuse guard (a ppid link is not followed blindly); cycle-safe.
pub fn tree_pids(entries: &[ProcEntry], root: u32) -> HashSet<u32> {
    let created = entries
        .iter()
        .find(|e| e.pid == root)
        .map_or(0, |e| e.created);
    walk(entries, HashMap::from([(root, created)]), |_| false)
        .into_keys()
        .collect()
}

/// A parent→child ppid edge is trustworthy only when both creation times are
/// known and the child was created no earlier than the parent. A `0` (unknown)
/// time, or a "child" older than its claimed parent (the parent pid was reused
/// after the child was born), is rejected.
fn edge_ok(parent_created: u64, child_created: u64) -> bool {
    parent_created != 0 && child_created != 0 && child_created >= parent_created
}

/// Walk the process tree from `seeds` (each `pid -> creation time`), following
/// only trustworthy ppid edges ([`edge_ok`]) and never descending into a pid
/// for which `skip` is true (and never recording it). Returns every reached
/// pid mapped to its creation time. Cycle-safe. Seeds are always recorded
/// (unless skipped) even when their own time is unknown.
pub(crate) fn walk(
    entries: &[ProcEntry],
    seeds: HashMap<u32, u64>,
    skip: impl Fn(u32) -> bool,
) -> HashMap<u32, u64> {
    let mut children: HashMap<u32, Vec<(u32, u64)>> = HashMap::new();
    for e in entries {
        children.entry(e.ppid).or_default().push((e.pid, e.created));
    }
    let mut out: HashMap<u32, u64> = HashMap::new();
    let mut stack: Vec<(u32, u64)> = seeds.into_iter().collect();
    while let Some((pid, created)) = stack.pop() {
        if skip(pid) || out.insert(pid, created).is_some() {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            for &(cpid, ccreated) in kids {
                if edge_ok(created, ccreated) && !skip(cpid) {
                    stack.push((cpid, ccreated));
                }
            }
        }
    }
    out
}

/// The subset of `pids` still present in `entries`.
/// (pid-based: a reused pid reads as alive — an accepted ceiling).
pub fn surviving_pids(pids: &HashSet<u32>, entries: &[ProcEntry]) -> HashSet<u32> {
    let alive: HashSet<u32> = entries.iter().map(|e| e.pid).collect();
    pids.intersection(&alive).copied().collect()
}

/// Creation time (FILETIME ticks) of the process behind `h`, or 0 when the
/// query fails. `h` needs `PROCESS_QUERY_LIMITED_INFORMATION`.
#[cfg(windows)]
pub(crate) fn handle_created(h: &std::os::windows::io::OwnedHandle) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let mut c = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut e, mut k, mut u) = (c, c, c);
    // SAFETY: an open process handle; the four FILETIMEs are out params.
    if unsafe { GetProcessTimes(h.as_raw_handle(), &mut c, &mut e, &mut k, &mut u) } == 0 {
        return 0;
    }
    (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime)
}

/// [`handle_created`] for `pid` through a short-lived query handle; 0 when
/// the open is denied or the pid is gone.
#[cfg(windows)]
fn pid_created(pid: u32) -> u64 {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: OpenProcess returns null on failure (checked); a non-null handle
    // is owned by OwnedHandle, which closes it on drop.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return 0;
        }
        handle_created(&OwnedHandle::from_raw_handle(h))
    }
}

/// A full process census, or `[]` on non-Windows / failure (an empty census makes the kill path fire-and-forget).
///
/// ponytail: one `OpenProcess` per process per call (unmeasured), paid every
/// 0.15 s minimizer pass while a job runs; a pid that
/// dies and is reused between the ToolHelp walk and its open gets the new
/// process's time. Upgrade: `NtQuerySystemInformation(SystemProcessInformation)`
/// returns every CreateTime in the same call as the census.
#[cfg(windows)]
pub fn process_snapshot() -> Vec<ProcEntry> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    // SAFETY: standard ToolHelp walk. The handle is checked against
    // INVALID_HANDLE_VALUE, the entry is zeroed with dwSize set, and the
    // snapshot handle is closed on every return path.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = core::mem::zeroed();
        e.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                out.push(ProcEntry {
                    pid: e.th32ProcessID,
                    ppid: e.th32ParentProcessID,
                    image: crate::process::wide_to_string(&e.szExeFile).to_ascii_lowercase(),
                    created: pid_created(e.th32ProcessID),
                });
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// Non-Windows fallback: no census (unverified; compile-only).
#[cfg(not(windows))]
pub fn process_snapshot() -> Vec<ProcEntry> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 100;
    const CHILD: u32 = 101;
    const GRANDCHILD: u32 = 102;

    #[test]
    fn tree_pids_follows_valid_time_ordered_edges() {
        // Each child is created after its parent: every edge is trustworthy.
        let entries = vec![
            ProcEntry::new(ROOT, 1, "root.exe").with_created(100),
            ProcEntry::new(CHILD, ROOT, "child.exe").with_created(200),
            ProcEntry::new(GRANDCHILD, CHILD, "grand.exe").with_created(300),
        ];
        let got = tree_pids(&entries, ROOT);
        assert_eq!(got, [ROOT, CHILD, GRANDCHILD].into_iter().collect());
    }

    #[test]
    fn tree_pids_skips_stale_parent_edge() {
        // CHILD claims ROOT as parent but was created *before* ROOT: ROOT's pid
        // was reused, so the edge is stale and CHILD must be excluded.
        let entries = vec![
            ProcEntry::new(ROOT, 1, "root.exe").with_created(500),
            ProcEntry::new(CHILD, ROOT, "child.exe").with_created(100),
        ];
        let got = tree_pids(&entries, ROOT);
        assert_eq!(got, [ROOT].into_iter().collect());
    }

    #[test]
    fn tree_pids_skips_unknown_times() {
        // An unknown creation time (open denied) is never a trustworthy edge.
        let entries = vec![
            ProcEntry::new(ROOT, 1, "root.exe").with_created(500),
            ProcEntry::new(CHILD, ROOT, "child.exe"), // created = 0
        ];
        let got = tree_pids(&entries, ROOT);
        assert_eq!(got, [ROOT].into_iter().collect());
    }
}
