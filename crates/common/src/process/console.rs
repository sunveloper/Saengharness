//! Hidden-console setup and the tool-console minimizer watchdog.
//!
//! Design notes:
//! - Saengharness is a *console-subsystem* exe (always starts owning a console), so
//!   [`ensure_hidden_console`] uses the attached-count rule from [`console_action`]:
//!   hide our own console only when we are the sole process attached; never hide a
//!   console shared with a terminal that launched us.
//! - The watchdog is two calls the bot makes at startup —
//!   [`ensure_hidden_console`] (console) and [`start_console_minimizer`]
//!   (thread). The gate (active children / terminal sessions) is injected as a
//!   [`GateState`] closure.
//! - The per-pass failure guard is `catch_unwind` (the thin Win32 calls return
//!   ignored error codes), logging the `console-window minimizer pass failed` line
//!   if a pass ever panics.
//!
//! Non-Windows builds are compile-only no-ops (unverified).

/// What [`ensure_hidden_console`] should do about this process's console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleAction {
    /// No console yet: allocate one and hide it (normal run).
    AllocThenHide,
    /// No console yet: allocate one, leave it visible (`show_tool_consoles`).
    AllocOnly,
    /// A console we own alone: hide it.
    Hide,
    /// Leave the console as is (shared with a terminal, or debug mode).
    Leave,
}

/// Decide what to do about the console, given whether one exists, how many
/// processes are attached to it, and the `show_tool_consoles` debug flag.
///
/// Pure; the Win32 calls in [`ensure_hidden_console`] are kept thin around it.
pub fn console_action(has_console: bool, attached_count: u32, show: bool) -> ConsoleAction {
    if !has_console {
        return if show {
            ConsoleAction::AllocOnly
        } else {
            ConsoleAction::AllocThenHide
        };
    }
    if show {
        return ConsoleAction::Leave;
    }
    // Only a console we alone own (exactly 1 attached) is ours to hide. >1 is
    // shared with the terminal that launched us; 0 means GetConsoleProcessList
    // failed, and hiding on a guess could hide a shared console.
    if attached_count == 1 {
        ConsoleAction::Hide
    } else {
        ConsoleAction::Leave
    }
}

/// What the minimizer gate sees this pass (injected by the bot at M2 from the
/// child registry / terminal sessions). `active` drives scanning; `jobs` and
/// `terminals` are for the heartbeat log only.
#[derive(Clone, Copy, Debug, Default)]
pub struct GateState {
    /// A backend CLI job or terminal shell is live right now.
    pub active: bool,
    /// Count of live backend CLI jobs (heartbeat only).
    pub jobs: usize,
    /// Count of live terminal-card shells (heartbeat only).
    pub terminals: usize,
}

/// Ensure this process owns exactly one console, hidden once (unless `show`).
/// Idempotent. No-op off Windows (unverified).
#[cfg(windows)]
pub fn ensure_hidden_console(show: bool) {
    win::ensure_hidden_console(show);
}

/// This process's console now: (has a console window, processes attached; 0 = no console or
/// the count failed). A `CREATE_NO_WINDOW` console reads `(false, >= 1)`.
#[cfg(windows)]
pub fn console_state() -> (bool, u32) {
    // SAFETY: GetConsoleWindow takes no arguments; attached_count fills a sized buffer.
    unsafe { (!win::GetConsoleWindow().is_null(), win::attached_count()) }
}

/// Non-Windows: no console to report (unverified).
#[cfg(not(windows))]
pub fn console_state() -> (bool, u32) {
    (false, 0)
}

/// Non-Windows no-op (unverified).
#[cfg(not(windows))]
pub fn ensure_hidden_console(show: bool) {
    let _ = show; // silent-ok: non-Windows no-op; the parameter is unused
}

/// Start the `console-window-minimizer` daemon thread, unless `show` (debug
/// mode logs that it was not started). Idempotent; the first call wins. `gate`
/// is polled each pass for what may be spawning. No-op off Windows.
#[cfg(windows)]
pub fn start_console_minimizer<F>(show: bool, gate: F)
where
    F: Fn() -> GateState + Send + 'static,
{
    win::start_console_minimizer(show, gate);
}

/// Non-Windows no-op (unverified).
#[cfg(not(windows))]
pub fn start_console_minimizer<F>(show: bool, gate: F)
where
    F: Fn() -> GateState + Send + 'static,
{
    let _ = (show, gate); // silent-ok: non-Windows no-op; the parameters are unused
}

// ----- Windows-only pure classification logic (used by `win`, tested below) --

#[cfg(windows)]
use std::collections::{HashMap, HashSet};

/// Window classes a tool console uses (classic conhost, Windows Terminal,
/// ConEmu).
#[cfg(windows)]
const CONSOLE_WINDOW_CLASSES: [&str; 3] = [
    "ConsoleWindowClass",
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "VirtualConsoleClass",
];

/// Images whose windows get hidden regardless of class, inside our tree.
#[cfg(windows)]
const MINIMIZER_TARGET_IMAGES: [&str; 4] = [
    "cc1.exe",
    "python.exe",
    "conhost.exe",
    "cygwin-console-helper.exe",
];

/// Images that qualify only once orphaned (console hosts with a dead parent).
#[cfg(windows)]
const ORPHAN_TARGET_IMAGES: [&str; 2] = ["conhost.exe", "cygwin-console-helper.exe"];

/// Title substrings that identify a target console outside our tree (e.g. a
/// Windows-Terminal window parented by svchost).
#[cfg(windows)]
const MINIMIZER_TARGET_TITLES: [&str; 2] = ["cc1.exe", "python.exe"];

/// Full-rate scan window after start, to sweep consoles the previous instance's
/// job kill orphaned (`_STARTUP_GRACE_S`).
#[cfg(windows)]
const STARTUP_GRACE_S: f64 = 60.0;

/// Idle scan cadence; the gate is never fully closed (`_IDLE_SCAN_INTERVAL_S`).
#[cfg(windows)]
const IDLE_SCAN_INTERVAL_S: f64 = 2.0;

/// Fast poll interval while scanning (`_minimize_..._loop(interval_s=0.15)`).
#[cfg(windows)]
const MINIMIZER_INTERVAL_S: f64 = 0.15;

/// Heartbeat log cadence (every 10 s).
#[cfg(windows)]
const HEARTBEAT_S: f64 = 10.0;

/// Clear the "already logged" set past this size (5000 entries).
#[cfg(windows)]
const REPORTED_CAP: usize = 5000;

/// DWM cloak attribute for the agent cursor overlay (`_DWMWA_CLOAK`).
#[cfg(windows)]
const DWMWA_CLOAK: u32 = 13;

/// Cua computer-use driver overlay window class (`_AGENT_OVERLAY_CLASS`).
#[cfg(windows)]
const AGENT_OVERLAY_CLASS: &str = "Cua.AgentCursorOverlay";

/// Whether the loop should run a scan pass this tick: not when tool consoles are
/// shown, else when active, in startup grace, or an idle scan is due.
#[cfg(windows)]
fn should_scan(show: bool, active: bool, in_startup_grace: bool, due_idle_scan: bool) -> bool {
    !show && (active || in_startup_grace || due_idle_scan)
}

#[cfg(windows)]
fn is_console_class(class: &str) -> bool {
    CONSOLE_WINDOW_CLASSES.contains(&class)
}

/// What to do with one visible window. Pure owner/class/title/orphan rules.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowVerdict {
    /// Hide it (`SW_HIDE`) and log once.
    Hide,
    /// A console window we deliberately did not touch; log once (diagnostic).
    SawNotHidden,
    /// Not a console window / our own launch console: ignore.
    Skip,
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn window_verdict(
    class: &str,
    title: &str,
    owner: u32,
    root: u32,
    related: &HashSet<u32>,
    direct_children: &HashSet<u32>,
    images: &HashMap<u32, String>,
    parents: &HashMap<u32, u32>,
) -> WindowVerdict {
    if !is_console_class(class) {
        return WindowVerdict::Skip;
    }
    // Our own launch console or a direct child's conhost: leave it.
    if owner == 0 || owner == root || direct_children.contains(&owner) {
        return WindowVerdict::Skip;
    }
    let title_l = title.to_ascii_lowercase();
    let title_hit = MINIMIZER_TARGET_TITLES.iter().any(|t| title_l.contains(t));
    let owner_img = images.get(&owner).map(String::as_str).unwrap_or("");
    let class_hit = if related.contains(&owner) {
        // In our tree: a console-class window (always true here) or a
        // target-image owner qualifies. The class check is redundant
        // after the filter above but kept as a guard.
        is_console_class(class) || MINIMIZER_TARGET_IMAGES.contains(&owner_img)
    } else {
        // Outside our tree: trust a title naming a target tool, or an orphaned
        // console host (its parent image is "" = not in the snapshot = dead).
        let parent_img = parents
            .get(&owner)
            .and_then(|p| images.get(p))
            .map(String::as_str)
            .unwrap_or("");
        title_hit || (ORPHAN_TARGET_IMAGES.contains(&owner_img) && parent_img.is_empty())
    };
    if class_hit || title_hit {
        WindowVerdict::Hide
    } else {
        WindowVerdict::SawNotHidden
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    pub(super) use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleProcessList};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible, SW_HIDE, ShowWindow,
    };

    use crate::process::snapshot::{process_snapshot, tree_pids};

    /// Guards the one-time thread start (one minimizer thread per process).
    static MINIMIZER_STARTED: AtomicBool = AtomicBool::new(false);

    /// Number of processes attached to this process's console.
    pub(super) unsafe fn attached_count() -> u32 {
        let mut buf = [0u32; 16];
        // SAFETY: buffer and its length match; the API fills at most `len`.
        unsafe { GetConsoleProcessList(buf.as_mut_ptr(), buf.len() as u32) }
    }

    pub(super) fn ensure_hidden_console(show: bool) {
        // SAFETY: console APIs with a null-checked window handle; ShowWindow on
        // a handle we obtained from the same API.
        unsafe {
            let hwnd = GetConsoleWindow();
            let has_console = !hwnd.is_null();
            let attached = if has_console { attached_count() } else { 0 };
            let action = console_action(has_console, attached, show);
            tracing::info!(action = ?action, attached, "process: console ensure hidden");
            match action {
                ConsoleAction::AllocThenHide => {
                    if AllocConsole() != 0 {
                        ShowWindow(GetConsoleWindow(), SW_HIDE);
                    }
                }
                ConsoleAction::AllocOnly => {
                    AllocConsole();
                }
                ConsoleAction::Hide => {
                    ShowWindow(hwnd, SW_HIDE);
                }
                ConsoleAction::Leave => {}
            }
        }
    }

    /// Outcome of a one-time minimizer start attempt (observable in tests).
    #[derive(Debug, PartialEq, Eq)]
    enum StartOutcome {
        /// The flag was already claimed; nothing to do.
        AlreadyStarted,
        /// `show_tool_consoles` debug mode: deliberately not started.
        ShowSkip,
        /// The spawn closure succeeded.
        Started,
        /// The spawn closure failed.
        SpawnFailed,
    }

    /// Claim `started` once and run `spawn`. A start or a `show` skip latches
    /// the flag, so repeat calls are idempotent and the `show` path never
    /// starts the thread; a failed spawn releases it so a later call retries.
    fn start_console_minimizer_once(
        started: &AtomicBool,
        show: bool,
        spawn: impl FnOnce() -> Result<(), ()>,
    ) -> StartOutcome {
        if started.swap(true, Ordering::SeqCst) {
            return StartOutcome::AlreadyStarted;
        }
        if show {
            return StartOutcome::ShowSkip;
        }
        match spawn() {
            Ok(()) => StartOutcome::Started,
            Err(()) => {
                started.store(false, Ordering::SeqCst);
                StartOutcome::SpawnFailed
            }
        }
    }

    pub(super) fn start_console_minimizer<F>(show: bool, gate: F)
    where
        F: Fn() -> GateState + Send + 'static,
    {
        let outcome = start_console_minimizer_once(&MINIMIZER_STARTED, show, move || {
            std::thread::Builder::new()
                .name("console-window-minimizer".into())
                .spawn(move || minimizer_loop(gate))
                .map(|_| ())
                .map_err(|e| {
                    tracing::warn!(error = %e, "process: console minimizer not started");
                })
        });
        match outcome {
            StartOutcome::AlreadyStarted => {}
            StartOutcome::ShowSkip => tracing::info!(
                outcome = "skipped",
                reason = "SHOW_TOOL_CONSOLES",
                "process: console minimizer"
            ),
            StartOutcome::Started => {
                tracing::info!(outcome = "started", "process: console minimizer")
            }
            StartOutcome::SpawnFailed => {}
        }
    }

    fn minimizer_loop<F: Fn() -> GateState>(gate: F) {
        let root = std::process::id();
        let mut reported: HashSet<usize> = HashSet::new();
        let started = Instant::now();
        let mut last_idle_scan: Option<Instant> = None;
        let mut last_heartbeat: Option<Instant> = None;
        let mut last_beat_state: Option<(bool, usize, usize)> = None;
        loop {
            // The watchdog must never die: a panicking pass is logged and the
            // loop continues (a panic guard).
            let pass = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if reported.len() > REPORTED_CAP {
                    reported.clear();
                }
                // Overlay hiding is ungated (the Cua agent runs independently).
                hide_agent_cursor_overlays(&mut reported);
                let g = gate();
                let now = Instant::now();
                let in_grace = now.duration_since(started).as_secs_f64() < STARTUP_GRACE_S;
                let due_idle = last_idle_scan
                    .is_none_or(|t| now.duration_since(t).as_secs_f64() >= IDLE_SCAN_INTERVAL_S);
                // The loop only runs when !show, so pass show = false.
                if should_scan(false, g.active, in_grace, due_idle) {
                    if !g.active {
                        last_idle_scan = Some(now);
                    }
                    minimize_descendant_console_windows_once(root, &mut reported);
                }
                if last_heartbeat.is_none_or(|t| now.duration_since(t).as_secs_f64() > HEARTBEAT_S)
                {
                    last_heartbeat = Some(now);
                    // INFO only when the state moved, else the 10 s beat floods the file log.
                    let state = (g.active, g.jobs, g.terminals);
                    let gate = if g.active { "active" } else { "idle" };
                    if last_beat_state != Some(state) {
                        last_beat_state = Some(state);
                        tracing::info!(
                            gate,
                            jobs = g.jobs,
                            terminals = g.terminals,
                            grace = in_grace,
                            "process: console minimizer heartbeat"
                        );
                    } else {
                        tracing::debug!(
                            gate,
                            jobs = g.jobs,
                            terminals = g.terminals,
                            grace = in_grace,
                            "process: console minimizer heartbeat"
                        );
                    }
                }
            }));
            if pass.is_err() {
                tracing::warn!(reason = "panic", "process: console minimizer pass failed");
            }
            std::thread::sleep(Duration::from_secs_f64(MINIMIZER_INTERVAL_S));
        }
    }

    /// One scan pass: hide visible tool-console windows under our tree (and
    /// orphans left by a previous instance).
    fn minimize_descendant_console_windows_once(root: u32, reported: &mut HashSet<usize>) {
        let entries = process_snapshot();
        let related = tree_pids(&entries, root);
        let mut images: HashMap<u32, String> = HashMap::with_capacity(entries.len());
        let mut parents: HashMap<u32, u32> = HashMap::with_capacity(entries.len());
        let mut direct_children: HashSet<u32> = HashSet::new();
        for e in &entries {
            images.insert(e.pid, e.image.clone());
            parents.insert(e.pid, e.ppid);
            if e.ppid == root {
                direct_children.insert(e.pid);
            }
        }

        let mut class_buf = [0u16; 64];
        let mut title_buf = [0u16; 128];
        for hwnd in enum_windows() {
            // SAFETY: `hwnd` came from EnumWindows this tick; the buffers and
            // their lengths match; the out-param pointer is valid.
            unsafe {
                if IsWindowVisible(hwnd) == 0 {
                    continue;
                }
                let n = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
                if n <= 0 {
                    continue;
                }
                let class = String::from_utf16_lossy(&class_buf[..n as usize]);
                if !is_console_class(&class) {
                    continue;
                }
                let mut owner: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut owner);
                let tn = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
                let title = String::from_utf16_lossy(&title_buf[..tn.max(0) as usize]);
                let verdict = window_verdict(
                    &class,
                    &title,
                    owner,
                    root,
                    &related,
                    &direct_children,
                    &images,
                    &parents,
                );
                let key = hwnd as usize;
                match verdict {
                    WindowVerdict::Hide => {
                        if reported.insert(key) {
                            tracing::info!(
                                class = ?class,
                                image = images.get(&owner).map(String::as_str).unwrap_or("?"),
                                pid = owner,
                                title = ?title,
                                "process: console window hidden"
                            );
                        }
                        ShowWindow(hwnd, SW_HIDE);
                    }
                    WindowVerdict::SawNotHidden => {
                        if reported.insert(key) {
                            tracing::info!(
                                class = ?class,
                                image = images.get(&owner).map(String::as_str).unwrap_or("?"),
                                pid = owner,
                                title = ?title,
                                "process: console window seen, not hidden"
                            );
                        }
                    }
                    WindowVerdict::Skip => {}
                }
            }
        }
    }

    /// Hide every visible Cua agent cursor overlay (any process).
    fn hide_agent_cursor_overlays(reported: &mut HashSet<usize>) {
        let class = crate::process::wide(AGENT_OVERLAY_CLASS);
        let mut prev: HWND = core::ptr::null_mut();
        loop {
            // SAFETY: a NUL-terminated class string that outlives the call; a
            // null parent and null window-name are valid per FindWindowExW.
            let hwnd = unsafe {
                FindWindowExW(
                    core::ptr::null_mut(),
                    prev,
                    class.as_ptr(),
                    core::ptr::null(),
                )
            };
            if hwnd.is_null() {
                break;
            }
            prev = hwnd;
            // SAFETY: `hwnd` is a live window handle from FindWindowExW.
            unsafe {
                if IsWindowVisible(hwnd) == 0 {
                    continue;
                }
                ShowWindow(hwnd, SW_HIDE);
                let cloak: i32 = 1;
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAK,
                    (&raw const cloak).cast(),
                    core::mem::size_of::<i32>() as u32,
                );
            }
            if reported.insert(hwnd as usize) {
                tracing::info!(
                    hwnd = hwnd as usize,
                    "process: console cursor overlay hidden"
                );
            }
        }
    }

    /// Collect every top-level window handle via `EnumWindows`.
    fn enum_windows() -> Vec<HWND> {
        let mut hwnds: Vec<HWND> = Vec::new();
        // SAFETY: `collect` only appends to the Vec behind `lparam`, and
        // EnumWindows is synchronous, so the pointer is valid for the call.
        unsafe {
            EnumWindows(Some(collect), &mut hwnds as *mut Vec<HWND> as LPARAM);
        }
        hwnds
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` is the `&mut Vec<HWND>` passed by `enum_windows`.
        let v = unsafe { &mut *(lparam as *mut Vec<HWND>) };
        v.push(hwnd);
        1
    }

    /// Real-window tests. Safety: every window acted on belongs to a process this test spawned
    /// (or a tiny overlay window it created itself). A desktop-wide pass or watchdog only runs
    /// after `plan` shows that no other window would be hidden, and the live tests run one at a
    /// time (`LIVE`). The test process's own console is never touched: the `ensure_hidden_console`
    /// and watchdog tests re-run this binary as a helper child with its own console.
    #[cfg(test)]
    mod live_tests {
        use super::*;
        use std::os::windows::process::CommandExt;
        use std::process::{Child, Command, Stdio};
        use std::sync::atomic::AtomicUsize;
        use std::sync::{Arc, Mutex};

        use windows_sys::Win32::System::Threading::{
            CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, DETACHED_PROCESS,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_POPUP, WS_VISIBLE,
        };

        use crate::process::kill::kill_process_tree;

        /// Live tests spawn windows and run desktop-wide passes: one at a time.
        static LIVE: Mutex<()> = Mutex::new(());
        const HELPER_ENV: &str = "SAENGHARNESS_CONSOLE_HELPER";

        /// Declared here: `WNDCLASSW` sits behind a windows-sys feature the crate does not enable.
        #[repr(C)]
        struct WndClassW {
            style: u32,
            wnd_proc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
            cls_extra: i32,
            wnd_extra: i32,
            instance: *mut core::ffi::c_void,
            icon: *mut core::ffi::c_void,
            cursor: *mut core::ffi::c_void,
            background: *mut core::ffi::c_void,
            menu_name: *const u16,
            class_name: *const u16,
        }

        #[link(name = "user32")]
        unsafe extern "system" {
            fn RegisterClassW(class: *const WndClassW) -> u16;
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> *mut core::ffi::c_void;
        }

        /// Kills (tree) and reaps every spawned child, also when a test panics.
        #[derive(Default)]
        struct Spawned(Vec<Child>);

        impl Drop for Spawned {
            fn drop(&mut self) {
                for child in &mut self.0 {
                    kill_process_tree(child.id());
                    let _ = child.wait();
                }
            }
        }

        fn window_info(hwnd: HWND) -> (String, String, u32) {
            let mut class_buf = [0u16; 64];
            let mut title_buf = [0u16; 128];
            let mut owner: u32 = 0;
            // SAFETY: `hwnd` came from EnumWindows; buffers and lengths match.
            unsafe {
                let n = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
                GetWindowThreadProcessId(hwnd, &mut owner);
                let tn = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
                (
                    String::from_utf16_lossy(&class_buf[..n.max(0) as usize]),
                    String::from_utf16_lossy(&title_buf[..tn.max(0) as usize]),
                    owner,
                )
            }
        }

        fn visible(hwnd: HWND) -> bool {
            // SAFETY: a stale handle just reports not visible.
            unsafe { IsWindowVisible(hwnd) != 0 }
        }

        /// What a pass rooted at `root` would do to every visible console window, without
        /// acting: the same inputs the pass builds, fed to `window_verdict`.
        fn plan(root: u32) -> Vec<(HWND, WindowVerdict)> {
            let entries = process_snapshot();
            let related = tree_pids(&entries, root);
            let images: HashMap<u32, String> =
                entries.iter().map(|e| (e.pid, e.image.clone())).collect();
            let parents: HashMap<u32, u32> = entries.iter().map(|e| (e.pid, e.ppid)).collect();
            let direct: HashSet<u32> = entries
                .iter()
                .filter(|e| e.ppid == root)
                .map(|e| e.pid)
                .collect();
            enum_windows()
                .into_iter()
                .filter(|&h| visible(h))
                .filter_map(|h| {
                    let (class, title, owner) = window_info(h);
                    is_console_class(&class).then(|| {
                        let v = window_verdict(
                            &class, &title, owner, root, &related, &direct, &images, &parents,
                        );
                        (h, v)
                    })
                })
                .collect()
        }

        fn visible_overlays() -> usize {
            let class = crate::process::wide(AGENT_OVERLAY_CLASS);
            let mut prev: HWND = core::ptr::null_mut();
            let mut n = 0;
            loop {
                // SAFETY: NUL-terminated class that outlives the call; null parent and name.
                let h = unsafe {
                    FindWindowExW(
                        core::ptr::null_mut(),
                        prev,
                        class.as_ptr(),
                        core::ptr::null(),
                    )
                };
                if h.is_null() {
                    return n;
                }
                prev = h;
                if visible(h) {
                    n += 1;
                }
            }
        }

        /// The visible console window matching `want(title, owner)`, bounded wait.
        fn wait_for_window(want: impl Fn(&str, u32) -> bool) -> HWND {
            let until = Instant::now() + Duration::from_secs(15);
            while Instant::now() < until {
                let found = enum_windows().into_iter().find(|&h| {
                    visible(h) && {
                        let (class, title, owner) = window_info(h);
                        is_console_class(&class) && want(&title, owner)
                    }
                });
                if let Some(h) = found {
                    return h;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("no matching visible console window");
        }

        #[test]
        fn overlay_window_is_hidden_once_and_a_hidden_one_is_left_alone() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            if visible_overlays() != 0 {
                eprintln!("skipped: a foreign agent cursor overlay is visible");
                return;
            }
            let class = crate::process::wide(AGENT_OVERLAY_CLASS);
            // SAFETY: the current module handle; a null name asks for the exe itself.
            let instance = unsafe { GetModuleHandleW(core::ptr::null()) };
            let wc = WndClassW {
                style: 0,
                wnd_proc: Some(DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: core::ptr::null_mut(),
                cursor: core::ptr::null_mut(),
                background: core::ptr::null_mut(),
                menu_name: core::ptr::null(),
                class_name: class.as_ptr(),
            };
            // SAFETY: a fully initialised class struct; a repeat registration just fails.
            unsafe { RegisterClassW(&wc) };
            // SAFETY: the window is made, used and destroyed on this thread, so the
            // cross-thread ShowWindow block (no message pump) cannot happen.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class.as_ptr(),
                    core::ptr::null(),
                    WS_POPUP | WS_VISIBLE,
                    -32000,
                    -32000,
                    1,
                    1,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                    instance,
                    core::ptr::null(),
                )
            };
            assert!(!hwnd.is_null(), "overlay stand-in not created");
            assert!(visible(hwnd));

            let mut reported = HashSet::new();
            hide_agent_cursor_overlays(&mut reported);
            let hidden = !visible(hwnd);
            let logged = reported.contains(&(hwnd as usize));
            // A second pass finds only the now-hidden window: skipped, nothing new logged.
            hide_agent_cursor_overlays(&mut reported);
            // SAFETY: destroys the window created above.
            unsafe { DestroyWindow(hwnd) };
            assert!(hidden, "overlay still visible after the pass");
            assert!(logged, "hidden overlay not recorded");
            assert_eq!(reported.len(), 1);
        }

        fn cmd() -> Command {
            let mut c = Command::new("cmd.exe");
            c.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c
        }

        #[test]
        fn a_pass_hides_a_descendant_console_and_only_logs_a_foreign_one() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            let title = format!("S1180A-{}", std::process::id());
            let mut spawned = Spawned::default();
            // root -> cmd -> `start` -> ping in its own console: a grandchild, so not skipped.
            let mut root = cmd();
            root.creation_flags(CREATE_NO_WINDOW).raw_arg(format!(
                "/d /c cmd /d /c start \"{title}\" /wait ping -n 60 -w 1000 127.0.0.1"
            ));
            let root = root.spawn().expect("spawn root");
            let root_pid = root.id();
            spawned.0.push(root);
            // A console of our own outside the root's tree: seen, never hidden.
            let mut other = Command::new("ping");
            other
                .args(["-n", "60", "127.0.0.1"])
                .creation_flags(CREATE_NEW_CONSOLE)
                .stdout(Stdio::null());
            let other = other.spawn().expect("spawn sibling");
            let other_pid = other.id();
            spawned.0.push(other);

            let wa = wait_for_window(|t, _| t.contains(&title));
            let wb = wait_for_window(|_, owner| owner == other_pid);
            let planned = plan(root_pid);
            let verdict = |h: HWND| planned.iter().find(|(w, _)| *w == h).map(|(_, v)| *v);
            assert_eq!(verdict(wa), Some(WindowVerdict::Hide));
            assert_eq!(verdict(wb), Some(WindowVerdict::SawNotHidden));
            if planned
                .iter()
                .any(|(w, v)| *v == WindowVerdict::Hide && *w != wa)
            {
                eprintln!("skipped: a foreign window would be hidden by the pass");
                return;
            }

            let mut reported = HashSet::new();
            minimize_descendant_console_windows_once(root_pid, &mut reported);
            assert!(!visible(wa), "descendant console still visible");
            assert!(visible(wb), "a console outside the tree was hidden");
            assert!(reported.contains(&(wa as usize)));
            assert!(reported.contains(&(wb as usize)));
            // The foreign one stays untouched on a repeat pass; nothing is logged again.
            let n = reported.len();
            minimize_descendant_console_windows_once(root_pid, &mut reported);
            assert!(visible(wb));
            assert_eq!(reported.len(), n);
        }

        /// Runs this binary's `helper` test as a child in `mode` and returns its `RESULT` line.
        fn run_helper(mode: &str, flags: u32) -> String {
            let name = format!("{}::helper", module_path!().trim_start_matches("common::"));
            let out = Command::new(std::env::current_exe().expect("test exe"))
                .args(["--exact", &name, "--nocapture", "--test-threads=1"])
                .env(HELPER_ENV, mode)
                .creation_flags(flags)
                .stdin(Stdio::null())
                .output()
                .expect("run helper");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success(), "helper {mode} failed: {text}");
            match text.rsplit_once("RESULT ") {
                Some((_, rest)) => rest.lines().next().unwrap_or("").trim().to_owned(),
                None => panic!("helper {mode} printed no RESULT: {text}"),
            }
        }

        /// Child side of `run_helper`; a no-op in a normal run.
        #[test]
        fn helper() {
            let Some(mode) = std::env::var_os(HELPER_ENV) else {
                return;
            };
            match mode.to_str().unwrap_or("") {
                "hide" | "show" => {
                    ensure_hidden_console(mode == "show");
                    // SAFETY: reads this helper's own console window.
                    let hwnd = unsafe { GetConsoleWindow() };
                    println!(
                        "RESULT window={} visible={}",
                        !hwnd.is_null(),
                        !hwnd.is_null() && visible(hwnd)
                    );
                }
                "watchdog" => helper_watchdog(),
                "watchdog_show" => {
                    let calls = Arc::new(AtomicUsize::new(0));
                    let seen = calls.clone();
                    start_console_minimizer(true, move || {
                        seen.fetch_add(1, Ordering::SeqCst);
                        GateState::default()
                    });
                    // The show call latched the flag: this one is a no-op.
                    start_console_minimizer(false, GateState::default);
                    println!(
                        "RESULT latched={} calls={}",
                        MINIMIZER_STARTED.load(Ordering::SeqCst),
                        calls.load(Ordering::SeqCst)
                    );
                }
                other => panic!("unknown helper mode {other:?}"),
            }
        }

        /// Starts the real watchdog thread (only when no foreign window or overlay is in
        /// its reach) and lets it run a panicking pass, then idle and active ones.
        fn helper_watchdog() {
            let me = std::process::id();
            if visible_overlays() != 0 || plan(me).iter().any(|(_, v)| *v == WindowVerdict::Hide) {
                println!("RESULT skipped");
                return;
            }
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            start_console_minimizer(false, move || {
                let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(n != 1, "synthetic gate failure");
                GateState {
                    active: n >= 3,
                    jobs: n,
                    terminals: 0,
                }
            });
            let until = Instant::now() + Duration::from_secs(10);
            while calls.load(Ordering::SeqCst) < 4 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            println!(
                "RESULT started={} calls={}",
                MINIMIZER_STARTED.load(Ordering::SeqCst),
                calls.load(Ordering::SeqCst)
            );
        }

        #[test]
        fn ensure_hidden_console_hides_a_sole_console_and_leaves_it_in_debug_mode() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            // A fresh console owned by the helper alone: hidden, or kept visible under `show`.
            assert_eq!(
                run_helper("hide", CREATE_NEW_CONSOLE),
                "window=true visible=false"
            );
            assert_eq!(
                run_helper("show", CREATE_NEW_CONSOLE),
                "window=true visible=true"
            );
        }

        #[test]
        fn ensure_hidden_console_allocates_when_there_is_none() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            // No console at all: one is allocated, hidden unless `show`.
            assert_eq!(
                run_helper("hide", DETACHED_PROCESS),
                "window=true visible=false"
            );
            assert_eq!(
                run_helper("show", DETACHED_PROCESS),
                "window=true visible=true"
            );
        }

        #[test]
        fn the_watchdog_thread_survives_a_panicking_pass_and_keeps_polling() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            let result = run_helper("watchdog", CREATE_NO_WINDOW);
            if result == "skipped" {
                eprintln!("skipped: a foreign window or overlay is in the watchdog's reach");
                return;
            }
            // Pass 1 panicked in the gate; the loop went on to at least three more passes.
            let calls: usize = result
                .rsplit_once("calls=")
                .and_then(|(_, n)| n.parse().ok())
                .expect("calls in result");
            assert!(result.starts_with("started=true"), "{result}");
            assert!(calls >= 4, "{result}");
        }

        #[test]
        fn show_mode_latches_the_flag_without_starting_the_watchdog() {
            let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                run_helper("watchdog_show", CREATE_NO_WINDOW),
                "latched=true calls=0"
            );
        }
    }

    #[cfg(test)]
    mod start_tests {
        use super::*;

        #[test]
        fn minimizer_start_flag_resets_on_spawn_failure() {
            let flag = AtomicBool::new(false);
            // First attempt fails to spawn the thread.
            assert_eq!(
                start_console_minimizer_once(&flag, false, || Err(())),
                StartOutcome::SpawnFailed
            );
            // A later call must still try (the failed attempt did not latch).
            assert_eq!(
                start_console_minimizer_once(&flag, false, || Ok(())),
                StartOutcome::Started
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_action_no_console_allocs_then_hides_unless_show() {
        assert_eq!(
            console_action(false, 0, false),
            ConsoleAction::AllocThenHide
        );
        assert_eq!(console_action(false, 0, true), ConsoleAction::AllocOnly);
    }

    #[test]
    fn console_action_sole_owner_hides_shared_leaves() {
        // We alone are attached: hide.
        assert_eq!(console_action(true, 1, false), ConsoleAction::Hide);
        // Shared with the launching terminal: never hide.
        assert_eq!(console_action(true, 2, false), ConsoleAction::Leave);
        // Debug mode: leave even when sole owner.
        assert_eq!(console_action(true, 1, true), ConsoleAction::Leave);
    }

    #[test]
    fn console_action_leaves_when_attached_count_unknown() {
        // GetConsoleProcessList failure reports 0; hiding on a guess could hide
        // a shared console, so only an exact count of 1 hides.
        assert_eq!(console_action(true, 0, false), ConsoleAction::Leave);
    }

    #[cfg(windows)]
    #[test]
    fn should_scan_gated_by_show_then_signals() {
        assert!(!should_scan(true, true, true, true)); // show wins: never scan
        assert!(should_scan(false, true, false, false)); // active
        assert!(should_scan(false, false, true, false)); // startup grace
        assert!(should_scan(false, false, false, true)); // idle due
        assert!(!should_scan(false, false, false, false)); // nothing
    }

    #[cfg(windows)]
    mod verdict {
        use super::*;

        fn images(pairs: &[(u32, &str)]) -> HashMap<u32, String> {
            pairs.iter().map(|(p, i)| (*p, i.to_string())).collect()
        }

        #[test]
        fn non_console_class_is_skipped() {
            assert_eq!(
                window_verdict(
                    "Chrome_WidgetWin_1",
                    "",
                    50,
                    1,
                    &HashSet::new(),
                    &HashSet::new(),
                    &HashMap::new(),
                    &HashMap::new(),
                ),
                WindowVerdict::Skip
            );
        }

        #[test]
        fn own_console_and_direct_child_are_skipped() {
            let direct: HashSet<u32> = [20u32].into_iter().collect();
            // owner == root
            assert_eq!(
                window_verdict(
                    "ConsoleWindowClass",
                    "",
                    1,
                    1,
                    &HashSet::new(),
                    &direct,
                    &HashMap::new(),
                    &HashMap::new()
                ),
                WindowVerdict::Skip
            );
            // owner is a direct child of root
            assert_eq!(
                window_verdict(
                    "ConsoleWindowClass",
                    "",
                    20,
                    1,
                    &HashSet::new(),
                    &direct,
                    &HashMap::new(),
                    &HashMap::new()
                ),
                WindowVerdict::Skip
            );
        }

        #[test]
        fn in_tree_console_is_hidden() {
            let related: HashSet<u32> = [1u32, 30, 40].into_iter().collect();
            assert_eq!(
                window_verdict(
                    "ConsoleWindowClass",
                    "",
                    40,
                    1,
                    &related,
                    &HashSet::new(),
                    &images(&[(40, "conhost.exe")]),
                    &HashMap::new(),
                ),
                WindowVerdict::Hide
            );
        }

        #[test]
        fn out_of_tree_title_hit_is_hidden() {
            // svchost-parented Windows Terminal whose title names a target tool.
            assert_eq!(
                window_verdict(
                    "CASCADIA_HOSTING_WINDOW_CLASS",
                    "C:\\...\\python.exe build",
                    900,
                    1,
                    &HashSet::new(),
                    &HashSet::new(),
                    &images(&[(900, "windowsterminal.exe")]),
                    &HashMap::new(),
                ),
                WindowVerdict::Hide
            );
        }

        #[test]
        fn out_of_tree_orphan_conhost_is_hidden_live_parent_is_not() {
            // Orphan: conhost whose parent pid 500 is absent from the snapshot.
            assert_eq!(
                window_verdict(
                    "ConsoleWindowClass",
                    "cmd",
                    700,
                    1,
                    &HashSet::new(),
                    &HashSet::new(),
                    &images(&[(700, "conhost.exe")]),
                    &[(700u32, 500u32)].into_iter().collect(),
                ),
                WindowVerdict::Hide
            );
            // Same conhost but with a live parent (500 present): not ours.
            assert_eq!(
                window_verdict(
                    "ConsoleWindowClass",
                    "cmd",
                    700,
                    1,
                    &HashSet::new(),
                    &HashSet::new(),
                    &images(&[(700, "conhost.exe"), (500, "explorer.exe")]),
                    &[(700u32, 500u32)].into_iter().collect(),
                ),
                WindowVerdict::SawNotHidden
            );
        }
    }
}
