//! Single-instance lock with interactive takeover.
//!
//! Design (single `saengharness.exe`):
//! - the lock holds `pid\nimage\ncreated\n`; a lock is held only when the live
//!   process at that pid is still our own image (`saengharness.exe`, matched via
//!   `QueryFullProcessImageNameW`) and, when recorded, the same creation time —
//!   so a reused pid reads as free.
//! - takeover kills the tree of just that pid (no related-ancestor walk).
//! - the confirm step is an injected closure; [`acquire_interactive`] uses a
//!   Win32 Yes/No message box with the Saengharness wording.

use std::path::{Path, PathBuf};

use crate::process::kill::kill_process_tree;

/// The parsed contents of a lock file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockFile {
    /// Recorded pid (0 = unparseable / empty).
    pub pid: u32,
    /// Recorded image basename, lowercased (`""` if absent).
    pub image: String,
    /// Recorded creation time (FILETIME ticks; 0 if absent).
    pub created: u64,
}

/// What a pid actually is right now (from the OS).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveProc {
    /// Lowercased image basename of the live process.
    pub image: String,
    /// Its creation time (FILETIME ticks; 0 if unknown).
    pub created: u64,
}

/// Parse `pid\nimage\ncreated\n` leniently (pid, image and
/// created lines). Non-empty trimmed lines only; a non-integer first line
/// yields pid 0.
pub fn parse_lock(raw: &str) -> LockFile {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let Some(pid) = lines.first().and_then(|l| l.parse::<u32>().ok()) else {
        return LockFile::default();
    };
    LockFile {
        pid,
        image: lines
            .get(1)
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default(), // silent-ok: Option::get on a short lock file; empty image means unknown
        created: lines
            .get(2)
            .and_then(|l| l.parse::<u64>().ok())
            .unwrap_or(0),
    }
}

/// Serialize a lock file body.
fn lock_body(pid: u32, image: &str, created: u64) -> String {
    format!("{pid}\n{image}\n{created}\n")
}

/// Pure takeover decision: is `f` held by a *different*, still-live instance of
/// our own image? Includes the creation-time
/// and image guards. `own_image` is our exe basename (`saengharness.exe`).
pub fn lock_held_by_other(
    f: &LockFile,
    own_pid: u32,
    live: Option<&LiveProc>,
    own_image: &str,
) -> bool {
    if f.pid == 0 || f.pid == own_pid {
        return false;
    }
    let Some(live) = live else {
        return false; // dead pid: the lock is stale
    };
    if live.image != own_image.to_ascii_lowercase() {
        return false; // a different program reused the pid: never ours to kill
    }
    // If both sides recorded a creation time and they differ, the pid was
    // reused by a *new* saengharness launch; treat the old lock as stale.
    if f.created != 0 && live.created != 0 && f.created != live.created {
        return false;
    }
    true
}

/// Held lock guard: removes the file on drop if it is still ours.
pub struct InstanceLock {
    path: PathBuf,
    pid: u32,
}

impl InstanceLock {
    /// Acquire the lock at `path`, consulting `live` for the recorded pid and
    /// asking `confirm(pid, image)` before a takeover. Returns:
    /// - `Ok(Some(lock))` — acquired (possibly after killing the other);
    /// - `Ok(None)` — another live instance holds it and `confirm` said no;
    /// - `Err` — the lock file could not be read for an unexpected reason.
    ///
    /// `live` lets tests inject liveness; production passes [`live_proc`].
    pub fn acquire(
        path: &Path,
        live: impl Fn(u32) -> Option<LiveProc>,
        confirm: impl Fn(u32, &str) -> bool,
    ) -> std::io::Result<Option<InstanceLock>> {
        let own_pid = std::process::id();
        let own_image = own_image();
        if let Some(existing) = read_lock(path)? {
            let held =
                lock_held_by_other(&existing, own_pid, live(existing.pid).as_ref(), &own_image);
            if held {
                if !confirm(existing.pid, &existing.image) {
                    tracing::info!(
                        pid = existing.pid,
                        outcome = "declined",
                        "process: lock held"
                    );
                    return Ok(None);
                }
                tracing::warn!(
                    pid = existing.pid,
                    image = if existing.image.is_empty() {
                        "?"
                    } else {
                        &existing.image
                    },
                    "process: lock takeover, killing holder"
                );
                kill_process_tree(existing.pid);
            }
        }
        let created = live(own_pid).map(|p| p.created).unwrap_or(0);
        if let Err(e) = std::fs::write(path, lock_body(own_pid, &own_image, created)) {
            tracing::warn!(path = %path.display(), error = %e, "process: lock file not written");
        }
        tracing::info!(path = %path.display(), pid = own_pid, outcome = "acquired", "process: lock");
        Ok(Some(InstanceLock {
            path: path.to_path_buf(),
            pid: own_pid,
        }))
    }

    /// [`acquire`](Self::acquire) with production liveness ([`live_proc`]) and a
    /// Win32 Yes/No takeover prompt. Off Windows the prompt defaults to yes
    /// (unverified).
    pub fn acquire_interactive(path: &Path) -> std::io::Result<Option<InstanceLock>> {
        InstanceLock::acquire(path, live_proc, confirm_takeover)
    }

    /// The pid recorded in this lock (our own).
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Remove only if the file still records our pid (release).
        match read_lock(&self.path) {
            Ok(Some(f)) if f.pid == self.pid => {
                if let Err(e) = std::fs::remove_file(&self.path) {
                    tracing::warn!(
                        path = %self.path.display(),
                        error = %e,
                        reason = "stale lock stays until the pid check reclaims it",
                        "process: lock release failed"
                    );
                }
            }
            _ => {}
        }
    }
}

/// Read and parse the lock file; `Ok(None)` when it does not exist.
fn read_lock(path: &Path) -> std::io::Result<Option<LockFile>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(parse_lock(&raw))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Our own exe basename, lowercased (`saengharness.exe` in production).
fn own_image() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        })
        .unwrap_or_default() // silent-ok: Option::file_name of an unresolvable exe path; empty image means unknown
}

/// What the live process at `pid` is (image + creation time), or `None` if the
/// pid is dead / inaccessible.
#[cfg(windows)]
pub fn live_proc(pid: u32) -> Option<LiveProc> {
    win::live_proc(pid)
}

/// Non-Windows fallback: liveness unknown, so nothing is ever "held by
/// another" (unverified; compile-only).
#[cfg(not(windows))]
pub fn live_proc(_pid: u32) -> Option<LiveProc> {
    None
}

/// The default takeover prompt: a Win32 Yes/No box. Yes kills the other
/// instance; No keeps it (we exit).
#[cfg(windows)]
pub fn confirm_takeover(pid: u32, image: &str) -> bool {
    win::confirm_takeover(pid, image)
}

/// Non-Windows fallback: proceed with takeover (unverified).
#[cfg(not(windows))]
pub fn confirm_takeover(_pid: u32, _image: &str) -> bool {
    true
}

#[cfg(windows)]
mod win {
    use super::LiveProc;
    use crate::process::{basename_lower, wide};

    pub(super) fn live_proc(pid: u32) -> Option<LiveProc> {
        use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
        use windows_sys::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        // SAFETY: OpenProcess is null-checked; buffers are sized and the handle
        // is closed on every path.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let image = if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                basename_lower(&String::from_utf16_lossy(&buf[..len as usize]))
            } else {
                CloseHandle(h);
                return None;
            };
            let mut c: FILETIME = core::mem::zeroed();
            let (mut e, mut k, mut u) = (c, c, c);
            let created = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 {
                ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64
            } else {
                0
            };
            CloseHandle(h);
            Some(LiveProc { image, created })
        }
    }

    pub(super) fn confirm_takeover(pid: u32, image: &str) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_ICONWARNING, MB_YESNO, MessageBoxW,
        };
        let label = if image.is_empty() {
            format!("PID {pid}")
        } else {
            format!("PID {pid} ({image})")
        };
        let text = wide(&format!(
            "Saengharness is already running ({label}).\n\n\
             Yes = kill that instance (and its child processes), then start this one.\n\
             No = keep the existing instance and exit."
        ));
        let caption = wide("Saengharness Bot");
        // SAFETY: both strings are NUL-terminated wide buffers that outlive the
        // call; a modal message box has no other invariants.
        let result = unsafe {
            MessageBoxW(
                core::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_YESNO | MB_ICONWARNING,
            )
        };
        result == IDYES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saeng(created: u64) -> Option<LiveProc> {
        Some(LiveProc {
            image: "saengharness.exe".into(),
            created,
        })
    }

    #[test]
    fn parse_lenient_pid_image_created() {
        assert_eq!(parse_lock(""), LockFile::default());
        assert_eq!(parse_lock("notanint\n"), LockFile::default());
        assert_eq!(
            parse_lock("1234\n"),
            LockFile {
                pid: 1234,
                image: String::new(),
                created: 0
            }
        );
        assert_eq!(
            parse_lock("  1234 \n Saengharness.EXE \n\n 999 \n"),
            LockFile {
                pid: 1234,
                image: "saengharness.exe".into(),
                created: 999
            }
        );
    }

    #[test]
    fn not_held_when_pid_zero_self_or_dead() {
        let f = LockFile {
            pid: 1234,
            image: "saengharness.exe".into(),
            created: 0,
        };
        // pid 0
        assert!(!lock_held_by_other(
            &LockFile::default(),
            999,
            saeng(0).as_ref(),
            "saengharness.exe"
        ));
        // our own pid
        assert!(!lock_held_by_other(
            &f,
            1234,
            saeng(0).as_ref(),
            "saengharness.exe"
        ));
        // dead pid
        assert!(!lock_held_by_other(&f, 999, None, "saengharness.exe"));
    }

    #[test]
    fn not_held_when_live_image_differs_or_pid_reused() {
        let f = LockFile {
            pid: 1234,
            image: "saengharness.exe".into(),
            created: 500,
        };
        // pid now belongs to an unrelated program
        let other = LiveProc {
            image: "chrome.exe".into(),
            created: 500,
        };
        assert!(!lock_held_by_other(
            &f,
            999,
            Some(&other),
            "saengharness.exe"
        ));
        // same image, different creation time: a new launch reused the pid
        assert!(!lock_held_by_other(
            &f,
            999,
            saeng(777).as_ref(),
            "saengharness.exe"
        ));
    }

    #[test]
    fn held_when_live_same_image_and_matching_or_absent_created() {
        let f = LockFile {
            pid: 1234,
            image: "saengharness.exe".into(),
            created: 500,
        };
        assert!(lock_held_by_other(
            &f,
            999,
            saeng(500).as_ref(),
            "saengharness.exe"
        ));
        // created unknown on one side -> fall back to image match (held)
        assert!(lock_held_by_other(
            &f,
            999,
            saeng(0).as_ref(),
            "saengharness.exe"
        ));
    }

    #[test]
    fn acquire_writes_lock_and_release_removes_it() {
        let dir = std::env::temp_dir().join(format!("saengharness_lock_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("saengharness.lock");
        let _ = std::fs::remove_file(&path);
        {
            // No existing lock -> acquired; confirm never consulted.
            let lock = InstanceLock::acquire(&path, |_| None, |_, _| panic!("no takeover"))
                .unwrap()
                .expect("acquired");
            assert_eq!(lock.pid(), std::process::id());
            let parsed = parse_lock(&std::fs::read_to_string(&path).unwrap());
            assert_eq!(parsed.pid, std::process::id());
        }
        // Drop released it.
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn acquire_returns_none_when_other_instance_and_declined() {
        let dir =
            std::env::temp_dir().join(format!("saengharness_lock_decline_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("saengharness.lock");
        std::fs::write(&path, lock_body(4242, "saengharness.exe", 0)).unwrap();
        // The takeover check compares the live image to *our* exe basename, so
        // the faked live process must report that same image to count as held.
        let own = own_image();
        let got = InstanceLock::acquire(
            &path,
            move |pid| {
                (pid == 4242).then(|| LiveProc {
                    image: own.clone(),
                    created: 0,
                })
            },
            |_, _| false,
        )
        .unwrap();
        assert!(got.is_none());
        assert!(
            path.exists(),
            "declined takeover must leave the lock in place"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
