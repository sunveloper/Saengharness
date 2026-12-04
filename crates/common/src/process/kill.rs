//! Process-tree kill with a kill-then-verify poll loop.
//!
//! `taskkill /F /T` is not trustworthy — a grandchild (git under node) can
//! survive and keep a `.git/index.lock` held while the next job starts — so we
//! snapshot before killing, kill the tree, then poll the collected pids until
//! they are gone. Passes share one deadline; each re-terminates every held
//! handle (the first also re-snapshots for children spawned after the census).
//!
//! Two safety properties this adds over a naive pid loop:
//! - **Handles, not pids.** At census every member is opened with
//!   `PROCESS_TERMINATE | SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION` and
//!   the handle is held until the kill returns. A held handle pins the pid, so
//!   a pid freed and reused mid-kill cannot redirect a terminate at an
//!   unrelated process. Survivorship is `WaitForSingleObject(h, 0)`, not a
//!   pid-still-present scan. A member's creation time is re-checked at open; a
//!   mismatch means the pid was already reused, and that pid is skipped.
//! - **Never the caller.** The lock takeover (`lock.rs`) kills the tree of the
//!   *old* instance, and a just-relaunched instance is a child of that old one
//!   so the walk can reach our own pid. The root is
//!   refused outright if it is pid 0/4/own ([`is_protected`]); own and its
//!   whole subtree are pruned from the member set; and the Win32 terminate
//!   re-guards 0/4/own through the handle as a backstop.
//!
//! The kill is Win32 `TerminateProcess` through a held handle, not `taskkill`.
//! Flow: census → kill → poll → retry → warn, with the two safety properties above.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::process::snapshot::{ProcEntry, walk};

/// Terminate passes before giving up (pass 1, then up to two retry passes).
const PASSES: u32 = 3;

/// Poll knobs. Defaults: 5 s deadline, 0.2 s poll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KillConfig {
    /// How long to wait for the tree to disappear before retrying survivors.
    pub deadline_s: f64,
    /// Sleep between verification polls.
    pub poll_s: f64,
}

impl Default for KillConfig {
    fn default() -> Self {
        Self {
            deadline_s: 5.0,
            poll_s: 0.2,
        }
    }
}

/// pid 0 (Idle), pid 4 (System) and the caller's own pid must never be killed.
fn is_protected(pid: u32, own: u32) -> bool {
    pid == 0 || pid == 4 || pid == own
}

/// OS operations the kill loop needs, injected so the poll/retry logic is
/// deterministic under test (a fake clock, a fake process world, recorded
/// terminates). `Handle` pins a process: it stays valid across a pid being
/// freed and reused.
pub trait KillOps {
    /// A pinning handle to one process.
    type Handle;
    /// Current process census (see [`crate::process::process_snapshot`]).
    fn snapshot(&self) -> Vec<ProcEntry>;
    /// The caller's own pid (never a kill target).
    fn own_pid(&self) -> u32;
    /// Open a pinning handle to `pid`, or `None` if it cannot be opened.
    fn open(&self, pid: u32) -> Option<Self::Handle>;
    /// Creation time (FILETIME ticks) behind `handle`, or 0 if unknown.
    fn created(&self, handle: &Self::Handle) -> u64;
    /// Whether the process behind `handle` is still running.
    fn alive(&self, handle: &Self::Handle) -> bool;
    /// Terminate the process behind `handle` (async; verify with `alive`).
    fn terminate(&self, handle: &Self::Handle);
    /// Monotonic seconds.
    fn monotonic(&self) -> f64;
    /// Sleep `secs` (advances a fake clock under test).
    fn sleep(&self, secs: f64);
}

/// Open+verify a member and route it into `held` (handle kept) or `unopened`
/// (open failed — fall back to a pid scan for it at the end). A creation-time
/// mismatch means the pid was reused since census, so the member is dropped.
fn admit<O: KillOps>(
    ops: &O,
    pid: u32,
    created: u64,
    held: &mut BTreeMap<u32, (O::Handle, u64)>,
    unopened: &mut Vec<u32>,
) {
    match ops.open(pid) {
        Some(h) if created == 0 || ops.created(&h) == created => {
            held.insert(pid, (h, created));
        }
        Some(_) => {} // pid reused since census: creation time differs, skip.
        None => unopened.push(pid),
    }
}

/// Re-snapshot and terminate any fresh descendant of a held member (a child
/// spawned between census and the first terminate pass), skipping `own`.
fn catch_spawned<O: KillOps>(
    ops: &O,
    own: u32,
    held: &mut BTreeMap<u32, (O::Handle, u64)>,
    unopened: &mut Vec<u32>,
) {
    let snap = ops.snapshot();
    let seeds: HashMap<u32, u64> = held.iter().map(|(p, (_, c))| (*p, *c)).collect();
    for (pid, created) in walk(&snap, seeds, move |p| is_protected(p, own)) {
        if held.contains_key(&pid) || unopened.contains(&pid) {
            continue;
        }
        let before = held.len();
        admit(ops, pid, created, held, unopened);
        if held.len() > before
            && let Some((h, _)) = held.get(&pid)
        {
            ops.terminate(h);
        }
    }
}

/// pids in `unopened` still present in a fresh census (only called when
/// `unopened` is non-empty).
fn unopened_alive<O: KillOps>(ops: &O, unopened: &[u32]) -> Vec<u32> {
    if unopened.is_empty() {
        return Vec::new();
    }
    let alive: HashSet<u32> = ops.snapshot().iter().map(|e| e.pid).collect();
    unopened
        .iter()
        .copied()
        .filter(|p| alive.contains(p))
        .collect()
}

/// Run the kill over injected ops; returns the sorted pids still alive after
/// retries. Empty = confirmed gone, or the census was empty (fire-and-forget).
/// A protected root (Idle, System, own pid) is never touched and comes back
/// as `[root]`.
pub(crate) fn run_kill<O: KillOps>(ops: &O, root: u32, cfg: KillConfig) -> Vec<u32> {
    let own = ops.own_pid();
    if is_protected(root, own) {
        tracing::warn!(
            pid = root,
            own,
            reason = "protected",
            "process: kill refused"
        );
        return vec![root];
    }

    let entries = ops.snapshot();
    let mut root_handle = ops.open(root);
    if entries.is_empty() {
        // Empty census (non-Windows, or the snapshot failed): fire-and-forget.
        if let Some(h) = &root_handle {
            ops.terminate(h);
        }
        return Vec::new();
    }
    let root_created = root_handle
        .as_ref()
        .map(|h| ops.created(h))
        .filter(|&c| c != 0)
        .or_else(|| entries.iter().find(|e| e.pid == root).map(|e| e.created))
        .unwrap_or(0);

    let members = walk(&entries, HashMap::from([(root, root_created)]), move |p| {
        is_protected(p, own)
    });

    let mut held: BTreeMap<u32, (O::Handle, u64)> = BTreeMap::new();
    let mut unopened: Vec<u32> = Vec::new();
    for (pid, created) in members {
        if pid == root {
            match root_handle.take() {
                Some(h) => {
                    held.insert(root, (h, root_created));
                }
                None => unopened.push(root),
            }
            continue;
        }
        admit(ops, pid, created, &mut held, &mut unopened);
    }

    let deadline = ops.monotonic() + cfg.deadline_s;
    for pass in 0..PASSES {
        for (h, _) in held.values() {
            ops.terminate(h);
        }
        if pass == 0 {
            catch_spawned(ops, own, &mut held, &mut unopened);
        }
        // Poll until nothing is alive or the deadline passes.
        loop {
            let alive: Vec<u32> = held
                .iter()
                .filter(|(_, (h, _))| ops.alive(h))
                .map(|(p, _)| *p)
                .collect();
            if alive.is_empty() && unopened_alive(ops, &unopened).is_empty() {
                return Vec::new();
            }
            if ops.monotonic() >= deadline {
                break;
            }
            ops.sleep(cfg.poll_s);
        }
    }

    let mut still: Vec<u32> = held
        .iter()
        .filter(|(_, (h, _))| ops.alive(h))
        .map(|(p, _)| *p)
        .collect();
    still.extend(unopened_alive(ops, &unopened));
    still.sort_unstable();
    still.dedup();
    still
}

/// Kill the tree over injected ops, logging a warning and returning `false`
/// when it is not confirmed gone. See [`kill_process_tree`].
pub fn kill_process_tree_with<O: KillOps>(ops: &O, pid: u32, cfg: KillConfig) -> bool {
    let started = std::time::Instant::now();
    let still = run_kill(ops, pid, cfg);
    let ms = started.elapsed().as_millis() as u64;
    if still.is_empty() {
        tracing::info!(pid, ms, outcome = "gone", "process: kill tree");
        return true;
    }
    tracing::warn!(pid, ms, still = ?still, outcome = "alive", "process: kill tree not confirmed");
    false
}

/// Kill the process tree rooted at `pid` with the default poll config.
/// Returns `true` when confirmed gone (or the census was empty).
pub fn kill_process_tree(pid: u32) -> bool {
    kill_process_tree_with(&default_ops(), pid, KillConfig::default())
}

/// [`kill_process_tree`] with custom poll knobs.
pub fn kill_process_tree_cfg(pid: u32, cfg: KillConfig) -> bool {
    kill_process_tree_with(&default_ops(), pid, cfg)
}

#[cfg(windows)]
fn default_ops() -> win::Win32KillOps {
    win::Win32KillOps::new()
}

#[cfg(not(windows))]
fn default_ops() -> noop::NoopKillOps {
    noop::NoopKillOps
}

#[cfg(windows)]
mod win {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::Instant;

    use super::KillOps;
    use crate::process::snapshot::{ProcEntry, handle_created, process_snapshot};

    /// Real Win32 kill ops: handles via `OpenProcess`, `TerminateProcess`, a
    /// wall clock, `thread::sleep`.
    pub(super) struct Win32KillOps {
        start: Instant,
        own: u32,
    }

    impl Win32KillOps {
        pub(super) fn new() -> Self {
            Self {
                start: Instant::now(),
                own: std::process::id(),
            }
        }
    }

    impl KillOps for Win32KillOps {
        type Handle = OwnedHandle;

        fn snapshot(&self) -> Vec<ProcEntry> {
            process_snapshot()
        }

        fn own_pid(&self) -> u32 {
            self.own
        }

        fn open(&self, pid: u32) -> Option<OwnedHandle> {
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE,
            };
            // SAFETY: OpenProcess returns null on failure (checked). A non-null
            // handle is wrapped in OwnedHandle, which closes it on drop.
            unsafe {
                let h = OpenProcess(
                    PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    pid,
                );
                if h.is_null() {
                    None
                } else {
                    Some(OwnedHandle::from_raw_handle(h))
                }
            }
        }

        fn created(&self, handle: &OwnedHandle) -> u64 {
            handle_created(handle)
        }

        fn alive(&self, handle: &OwnedHandle) -> bool {
            use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
            use windows_sys::Win32::System::Threading::WaitForSingleObject;
            // SAFETY: a live process handle; 0 timeout = poll, no block.
            let signaled =
                unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } == WAIT_OBJECT_0;
            !signaled
        }

        fn terminate(&self, handle: &OwnedHandle) {
            use windows_sys::Win32::System::Threading::{GetProcessId, TerminateProcess};
            // SAFETY: a live process handle. The own/Idle/System guard here is a
            // backstop: the member walk already prunes them.
            unsafe {
                let pid = GetProcessId(handle.as_raw_handle());
                if super::is_protected(pid, self.own) {
                    return;
                }
                TerminateProcess(handle.as_raw_handle(), 1);
            }
        }

        fn monotonic(&self) -> f64 {
            self.start.elapsed().as_secs_f64()
        }

        fn sleep(&self, secs: f64) {
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
        }
    }
}

#[cfg(not(windows))]
mod noop {
    use super::KillOps;
    use crate::process::snapshot::ProcEntry;

    /// Non-Windows fallback: empty census makes the kill fire-and-forget
    /// (unverified; compile-only).
    pub(super) struct NoopKillOps;

    impl KillOps for NoopKillOps {
        type Handle = ();
        fn snapshot(&self) -> Vec<ProcEntry> {
            Vec::new()
        }
        fn own_pid(&self) -> u32 {
            std::process::id()
        }
        fn open(&self, _pid: u32) -> Option<()> {
            None
        }
        fn created(&self, _handle: &()) -> u64 {
            0
        }
        fn alive(&self, _handle: &()) -> bool {
            false
        }
        fn terminate(&self, _handle: &()) {}
        fn monotonic(&self) -> f64 {
            0.0
        }
        fn sleep(&self, _secs: f64) {}
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::process::snapshot::{ProcEntry, surviving_pids, tree_pids};

    const ROOT: u32 = 100;
    const CHILD: u32 = 101;
    const GRANDCHILD: u32 = 102;
    const UNRELATED: u32 = 900;

    fn tree() -> Vec<ProcEntry> {
        vec![
            ProcEntry::new(ROOT, 0, "cmd.exe").with_created(1000),
            ProcEntry::new(CHILD, ROOT, "node.exe").with_created(2000),
            ProcEntry::new(GRANDCHILD, CHILD, "git.exe").with_created(3000),
        ]
    }

    /// A fake process world. `terminate` records the pid and (first call only)
    /// spawns any deferred child, then kills the pid unless it still has
    /// `resist` lives left. `open`/`created` read a map that persists past
    /// death, so a held handle keeps working — exactly the pinning property.
    struct World {
        procs: Vec<ProcEntry>,
        created: HashMap<u32, u64>,
        terminated: Vec<u32>,
        resist: HashMap<u32, usize>,
        spawn_on_first: Vec<ProcEntry>,
        first_terminate_done: bool,
        now: f64,
    }

    struct FakeOps {
        w: RefCell<World>,
        own: u32,
        census_fails: bool,
        snapshots: Cell<usize>,
    }

    impl FakeOps {
        fn new(procs: Vec<ProcEntry>) -> Self {
            let created = procs.iter().map(|e| (e.pid, e.created)).collect();
            Self {
                w: RefCell::new(World {
                    procs,
                    created,
                    terminated: Vec::new(),
                    resist: HashMap::new(),
                    spawn_on_first: Vec::new(),
                    first_terminate_done: false,
                    now: 0.0,
                }),
                own: 7777,
                census_fails: false,
                snapshots: Cell::new(0),
            }
        }

        fn own(mut self, pid: u32) -> Self {
            self.own = pid;
            self
        }

        /// Every current process survives `n` terminates before dying.
        fn resist(self, n: usize) -> Self {
            {
                let mut w = self.w.borrow_mut();
                let pids: Vec<u32> = w.procs.iter().map(|e| e.pid).collect();
                for p in pids {
                    w.resist.insert(p, n);
                }
            }
            self
        }

        /// `child` is born on the first terminate (a kill-time spawn race).
        fn spawn_on_first(self, child: ProcEntry) -> Self {
            {
                let mut w = self.w.borrow_mut();
                w.created.insert(child.pid, child.created);
                w.spawn_on_first.push(child);
            }
            self
        }

        fn census_fails(mut self) -> Self {
            self.census_fails = true;
            self
        }

        fn terminated(&self) -> Vec<u32> {
            self.w.borrow().terminated.clone()
        }

        fn now(&self) -> f64 {
            self.w.borrow().now
        }
    }

    impl KillOps for FakeOps {
        type Handle = u32;

        fn snapshot(&self) -> Vec<ProcEntry> {
            self.snapshots.set(self.snapshots.get() + 1);
            if self.census_fails {
                return Vec::new();
            }
            self.w.borrow().procs.clone()
        }

        fn own_pid(&self) -> u32 {
            self.own
        }

        fn open(&self, pid: u32) -> Option<u32> {
            self.w.borrow().created.contains_key(&pid).then_some(pid)
        }

        fn created(&self, handle: &u32) -> u64 {
            self.w.borrow().created.get(handle).copied().unwrap_or(0)
        }

        fn alive(&self, handle: &u32) -> bool {
            self.w.borrow().procs.iter().any(|e| e.pid == *handle)
        }

        fn terminate(&self, handle: &u32) {
            let mut w = self.w.borrow_mut();
            w.terminated.push(*handle);
            if !w.first_terminate_done {
                w.first_terminate_done = true;
                let spawned = std::mem::take(&mut w.spawn_on_first);
                w.procs.extend(spawned);
            }
            match w.resist.get(handle).copied() {
                Some(n) if n > 0 => {
                    w.resist.insert(*handle, n - 1);
                }
                _ => w.procs.retain(|e| e.pid != *handle),
            }
        }

        fn monotonic(&self) -> f64 {
            self.w.borrow().now
        }

        fn sleep(&self, secs: f64) {
            self.w.borrow_mut().now += secs;
        }
    }

    fn fast() -> KillConfig {
        KillConfig {
            deadline_s: 0.01,
            poll_s: 0.2,
        }
    }

    #[test]
    fn kill_signature_is_backward_compatible() {
        let d = KillConfig::default();
        assert_eq!(d.deadline_s, 5.0);
        assert_eq!(d.poll_s, 0.2);
    }

    #[test]
    fn is_protected_covers_idle_system_and_self() {
        assert!(is_protected(0, 7777));
        assert!(is_protected(4, 7777));
        assert!(is_protected(7777, 7777));
        assert!(!is_protected(ROOT, 7777));
    }

    #[test]
    fn tree_pids_collects_descendants() {
        let entries = vec![
            ProcEntry::new(ROOT, 0, "cmd.exe").with_created(1000),
            ProcEntry::new(CHILD, ROOT, "node.exe").with_created(2000),
            ProcEntry::new(GRANDCHILD, CHILD, "git.exe").with_created(3000),
            ProcEntry::new(UNRELATED, 1, "python.exe").with_created(1500),
            ProcEntry::new(5, UNRELATED, "notepad.exe").with_created(2500),
        ];
        let want: HashSet<u32> = [ROOT, CHILD, GRANDCHILD].into_iter().collect();
        assert_eq!(tree_pids(&entries, ROOT), want);
    }

    #[test]
    fn surviving_pids_filters_dead() {
        let pids: HashSet<u32> = [ROOT, CHILD, GRANDCHILD].into_iter().collect();
        let alive = vec![
            ProcEntry::new(CHILD, ROOT, "node.exe"),
            ProcEntry::new(UNRELATED, 1, "explorer.exe"),
        ];
        assert_eq!(surviving_pids(&pids, &alive), [CHILD].into_iter().collect());
        assert_eq!(surviving_pids(&pids, &[]), HashSet::new());
        assert_eq!(surviving_pids(&HashSet::new(), &alive), HashSet::new());
    }

    #[test]
    fn kill_returns_true_when_tree_disappears() {
        // Every member dies on the first terminate.
        let ops = FakeOps::new(tree());
        assert!(kill_process_tree_with(&ops, ROOT, fast()));
        assert_eq!(ops.terminated(), vec![ROOT, CHILD, GRANDCHILD]);
        assert_eq!(ops.now(), 0.0);
    }

    #[test]
    fn kill_retries_survivors_individually_then_true() {
        // The retry pass re-terminates every held handle. Each member survives one
        // terminate, dies on the retry pass.
        let ops = FakeOps::new(tree()).resist(1);
        assert!(kill_process_tree_with(&ops, ROOT, fast()));
        assert_eq!(
            ops.terminated(),
            vec![ROOT, CHILD, GRANDCHILD, ROOT, CHILD, GRANDCHILD]
        );
        assert_eq!(ops.now(), 0.2); // exactly one poll sleep between passes
    }

    #[test]
    fn kill_returns_false_and_warns_when_pid_survives() {
        let ops = FakeOps::new(tree()).resist(usize::MAX); // immortal
        assert!(!kill_process_tree_with(&ops, ROOT, fast()));

        let ops2 = FakeOps::new(tree()).resist(usize::MAX);
        assert_eq!(run_kill(&ops2, ROOT, fast()), vec![ROOT, CHILD, GRANDCHILD]);
    }

    #[test]
    fn kill_skips_verification_when_snapshot_empty() {
        // Empty census (non-Windows, or the snapshot failed): one terminate of
        // the root through its handle, no polling, true.
        let ops = FakeOps::new(tree()).census_fails();
        assert!(kill_process_tree_with(&ops, ROOT, KillConfig::default()));
        assert_eq!(ops.snapshots.get(), 1);
        assert_eq!(ops.terminated(), vec![ROOT]);
        assert_eq!(ops.now(), 0.0);
    }

    #[test]
    fn kill_refuses_protected_root() {
        // The root is our own pid: refuse, terminate nothing. (hazard: the lock
        // takeover can root the walk at a relaunched-self.)
        let own = 7777;
        let ops = FakeOps::new(tree()).own(own);
        assert_eq!(run_kill(&ops, own, fast()), vec![own]);
        assert!(ops.terminated().is_empty());
    }

    #[test]
    fn kill_never_touches_own_process() {
        // own is a descendant of the kill root; own and its subtree must be
        // pruned, not terminated.
        const OWN: u32 = 5555;
        const OWN_CHILD: u32 = 6000;
        let procs = vec![
            ProcEntry::new(ROOT, 0, "cmd.exe").with_created(1000),
            ProcEntry::new(OWN, ROOT, "saengharness.exe").with_created(2000),
            ProcEntry::new(OWN_CHILD, OWN, "node.exe").with_created(3000),
        ];
        let ops = FakeOps::new(procs).own(OWN);
        assert!(kill_process_tree_with(&ops, ROOT, fast()));
        assert_eq!(ops.terminated(), vec![ROOT]);
    }

    #[test]
    fn kill_catches_child_spawned_after_census() {
        // A descendant born during the first terminate pass must still be
        // caught by the re-snapshot, not left orphaned.
        const LATE: u32 = 777;
        let ops = FakeOps::new(tree())
            .spawn_on_first(ProcEntry::new(LATE, CHILD, "git.exe").with_created(2500));
        assert!(kill_process_tree_with(&ops, ROOT, fast()));
        assert!(
            ops.terminated().contains(&LATE),
            "late child {LATE} was not terminated: {:?}",
            ops.terminated()
        );
    }
}
