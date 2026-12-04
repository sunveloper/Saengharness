//! Tray icon: menu "Saengharness (Running)" (disabled),
//! "Restart", "Exit"; icon `assets/Lara2.ico`. The main thread pumps Win32 messages
//! ([`host`]), the bot runs on its own thread; boot [`attach`]es the bot once it holds the lock,
//! and the icon shows then. Raw `windows-sys` (`Shell_NotifyIconW`), no tray crate: docs/tray.md.

use std::io;
use std::sync::{Mutex, PoisonError, Weak};
use std::time::Duration;

/// The disabled first menu row, with the build version ([`crate::VERSION`]; docs/tray.md#version).
pub const TITLE: &str = concat!(
    "Saengharness ",
    env!("SAENGHARNESS_BUILD_VERSION"),
    " (Running)"
);
/// The icon's hover text: name and build version.
pub const TOOLTIP: &str = concat!("Saengharness ", env!("SAENGHARNESS_BUILD_VERSION"));
/// The hidden window's class; [`post_menu_command`] finds the window by it.
pub const WINDOW_CLASS: &str = "SaengharnessTray";
pub const ID_TITLE: usize = 1;
pub const ID_RESTART: usize = 2;
pub const ID_EXIT: usize = 3;
/// After Exit, how long [`host`] waits for the bot thread before the process exits anyway.
pub const EXIT_GRACE: Duration = Duration::from_secs(5);

/// One menu row; `id` is the `WM_COMMAND` id.
#[derive(Debug)]
pub struct Item {
    pub id: usize,
    pub label: &'static str,
}

pub const ITEMS: [Item; 3] = [
    Item {
        id: ID_TITLE,
        label: TITLE,
    },
    Item {
        id: ID_RESTART,
        label: "Restart",
    },
    Item {
        id: ID_EXIT,
        label: "Exit",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Restart,
    Exit,
}

/// The action of menu id `id`; the title row and unknown ids have none.
pub fn menu_action(id: usize) -> Option<TrayAction> {
    match id {
        ID_RESTART => Some(TrayAction::Restart),
        ID_EXIT => Some(TrayAction::Exit),
        _ => None,
    }
}

/// What the tray drives; `lifecycle::Bot` is the one implementation, tests fake it.
pub trait TrayTarget: Send + Sync {
    /// Exit: kill the backend children, release the lock, stop the bot.
    fn tray_exit(&self);
    /// Restart: the self-restart (successor spawn).
    fn tray_restart(&self) -> io::Result<()>;
}

/// Runs `action` on `target`; true = quit the tray loop now (Exit). Restart quits once the bot
/// returns ([`host`] gets its done message); a failed restart keeps the tray up.
pub fn on_action(action: TrayAction, target: &dyn TrayTarget) -> bool {
    tracing::info!(action = ?action, "tray: menu");
    match action {
        TrayAction::Exit => {
            target.tray_exit();
            true
        }
        TrayAction::Restart => {
            if let Err(error) = target.tray_restart() {
                tracing::warn!(%error, reason = "restart failed; tray stays", "tray: restart");
            }
            false
        }
    }
}

static TARGET: Mutex<Option<Weak<dyn TrayTarget>>> = Mutex::new(None);

fn target() -> Option<std::sync::Arc<dyn TrayTarget>> {
    TARGET
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(Weak::upgrade)
}

/// Boot, once the bot holds the lock: the menu drives `target` and the icon shows. Without a
/// [`host`] (tests, the tool subcommands) only stores it.
pub fn attach(target: Weak<dyn TrayTarget>) {
    *TARGET.lock().unwrap_or_else(PoisonError::into_inner) = Some(target);
    let shown = imp::post_attach();
    tracing::info!(hosted = shown, "tray: attached");
}

/// Runs `f` on a bot thread while this (main) thread pumps the tray's messages. `Some` = what
/// `f` returned; `None` = Exit was chosen and `f` did not return within [`EXIT_GRACE`]: the
/// caller exits the process. No tray window (off Windows, or the window failed): `f` runs here.
pub fn host<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    imp::host(f)
}

/// Posts menu command `id` to the tray window of process `pid`, as a click on that row would;
/// false = no such window. The tray smoke drives Exit with it.
pub fn post_menu_command(pid: u32, id: usize) -> bool {
    imp::post_menu_command(pid, id)
}

#[cfg(not(windows))]
mod imp {
    pub fn post_attach() -> bool {
        false
    }

    pub fn host<R>(f: impl FnOnce() -> R) -> Option<R> {
        tracing::warn!(reason = "no tray off Windows", "tray: host skipped");
        Some(f())
    }

    pub fn post_menu_command(_pid: u32, _id: usize) -> bool {
        false
    }
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowExW, GetCursorPos, GetMessageW,
        GetSystemMetrics, GetWindowThreadProcessId, HICON, IDI_APPLICATION, LR_DEFAULTCOLOR,
        LoadIconW, LookupIconIdFromDirectoryEx, MF_GRAYED, MF_STRING, MSG, PostMessageW,
        PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXICON, SM_CYICON,
        SetForegroundWindow, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_COMMAND,
        WM_ENDSESSION, WM_LBUTTONUP, WM_NULL, WM_QUERYENDSESSION, WM_RBUTTONUP, WNDCLASSEXW,
    };

    use super::{EXIT_GRACE, ITEMS, TOOLTIP, WINDOW_CLASS, menu_action, on_action, target};

    const ICON: &[u8] = include_bytes!("../../../assets/Lara2.ico");
    /// Boot attached the bot: show the icon.
    const WM_ATTACH: u32 = WM_APP + 1;
    /// The icon's callback (clicks).
    const WM_TRAY: u32 = WM_APP + 2;
    /// The bot thread returned.
    const WM_DONE: u32 = WM_APP + 3;

    /// The tray window; 0 = no host.
    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    /// `TaskbarCreated`: Explorer restarted, the icon must be added again.
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static ICON_SHOWN: AtomicIsize = AtomicIsize::new(0);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn window() -> HWND {
        WINDOW.load(Ordering::SeqCst) as HWND
    }

    pub fn post_attach() -> bool {
        let hwnd = window();
        // SAFETY: posting to a window handle is safe even if it is gone.
        !hwnd.is_null() && unsafe { PostMessageW(hwnd, WM_ATTACH, 0, 0) } != 0
    }

    pub fn post_menu_command(pid: u32, id: usize) -> bool {
        let class = wide(WINDOW_CLASS);
        let mut after: HWND = null_mut();
        loop {
            // SAFETY: `class` is NUL-terminated and outlives the call.
            after = unsafe { FindWindowExW(null_mut(), after, class.as_ptr(), null()) };
            if after.is_null() {
                return false;
            }
            let mut owner = 0;
            // SAFETY: `owner` is a valid out pointer.
            unsafe { GetWindowThreadProcessId(after, &mut owner) };
            if owner == pid {
                // SAFETY: as in `post_attach`.
                return unsafe { PostMessageW(after, WM_COMMAND, id, 0) } != 0;
            }
        }
    }

    fn icon() -> HICON {
        // SAFETY: `ICON` is a whole `.ico` file; both calls only read within it.
        unsafe {
            // Loads this size (`LR_DEFAULTSIZE`) and Explorer scales
            // it to the tray.
            let (cx, cy) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
            let offset = LookupIconIdFromDirectoryEx(ICON.as_ptr(), 1, cx, cy, LR_DEFAULTCOLOR);
            let offset = usize::try_from(offset).unwrap_or(0);
            if offset > 0 && offset < ICON.len() {
                let bits = &ICON[offset..];
                let size = u32::try_from(bits.len()).unwrap_or(u32::MAX);
                let icon = CreateIconFromResourceEx(bits.as_ptr(), size, 1, 0x0003_0000, cx, cy, 0);
                if !icon.is_null() {
                    return icon;
                }
            }
            tracing::warn!(
                reason = "Lara2.ico unreadable; stock icon",
                "tray: icon fallback"
            );
            LoadIconW(null_mut(), IDI_APPLICATION)
        }
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(TOOLTIP.encode_utf16()) {
            *slot = unit;
        }
        data
    }

    fn show_icon(hwnd: HWND) {
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = icon();
        // SAFETY: `data` is a fully initialised NOTIFYICONDATAW.
        let shown = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
        ICON_SHOWN.store(isize::from(shown), Ordering::SeqCst);
        if shown {
            tracing::info!("tray: icon shown");
        } else {
            tracing::warn!(reason = "Shell_NotifyIconW refused", "tray: icon not shown");
        }
    }

    fn hide_icon(hwnd: HWND) {
        if ICON_SHOWN.swap(0, Ordering::SeqCst) != 0 {
            let data = icon_data(hwnd);
            // SAFETY: as in `show_icon`.
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }

    fn show_menu(hwnd: HWND) {
        // SAFETY: the menu is created, shown and destroyed here; every string outlives its call.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            for item in &ITEMS {
                let flags = if menu_action(item.id).is_some() {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let label = wide(item.label);
                AppendMenuW(menu, flags, item.id, label.as_ptr());
            }
            let mut at = POINT { x: 0, y: 0 };
            GetCursorPos(&mut at);
            // Without the foreground the menu never closes on an outside click (MS KB135788).
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }
    }

    fn quit(hwnd: HWND) {
        hide_icon(hwnd);
        // SAFETY: ends this thread's message loop.
        unsafe { PostQuitMessage(0) };
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_ATTACH => show_icon(hwnd),
            WM_TRAY => {
                let event = u32::try_from(lparam & 0xFFFF).unwrap_or(0);
                if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                    show_menu(hwnd);
                }
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if let Some(action) = menu_action(id) {
                    match target() {
                        Some(bot) => {
                            if on_action(action, bot.as_ref()) {
                                quit(hwnd);
                            }
                        }
                        None if action == super::TrayAction::Exit => {
                            tracing::warn!(reason = "bot not attached", "tray: exit early");
                            quit(hwnd);
                        }
                        None => {
                            tracing::warn!(reason = "bot not attached", "tray: restart skipped");
                        }
                    }
                }
            }
            WM_DONE => {
                tracing::info!("tray: bot returned");
                quit(hwnd);
            }
            // Logged only: Windows ends the process after WM_ENDSESSION (docs/logging.md).
            WM_QUERYENDSESSION => {
                tracing::warn!(
                    flags = lparam,
                    "tray: windows session ending (WM_QUERYENDSESSION)"
                );
                return 1;
            }
            WM_ENDSESSION => {
                tracing::warn!(ending = wparam != 0, flags = lparam, "tray: WM_ENDSESSION");
            }
            _ if message != 0 && message == TASKBAR_CREATED.load(Ordering::SeqCst) => {
                if target().is_some() {
                    tracing::info!("tray: taskbar restarted; icon re-added");
                    show_icon(hwnd);
                }
            }
            // SAFETY: the default handling for every other message.
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        0
    }

    fn create_window() -> Option<HWND> {
        let class = wide(WINDOW_CLASS);
        // SAFETY: plain Win32 registration + creation; `class` outlives both calls.
        unsafe {
            let instance = GetModuleHandleW(null());
            let spec = WNDCLASSEXW {
                cbSize: u32::try_from(size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            if RegisterClassExW(&spec) == 0 {
                return None;
            }
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::SeqCst,
            );
            let title = wide(TOOLTIP);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            (!hwnd.is_null()).then_some(hwnd)
        }
    }

    pub fn host<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
        let Some(hwnd) = create_window() else {
            tracing::warn!(reason = "tray window not created", "tray: host skipped");
            return Some(f());
        };
        WINDOW.store(hwnd as isize, Ordering::SeqCst);
        let (sent, done) = mpsc::channel();
        let bot = std::thread::Builder::new()
            .name("bot".to_owned())
            .spawn(move || {
                let result = f();
                // silent-ok: receiver dropped means the waiting caller already gave up; nothing to deliver
                let _ = sent.send(result);
                // SAFETY: as in `post_attach`.
                unsafe { PostMessageW(window(), WM_DONE, 0, 0) };
            });
        if let Err(error) = bot {
            tracing::error!(%error, "tray: bot thread not started");
            WINDOW.store(0, Ordering::SeqCst);
            // SAFETY: our own window, on its own thread.
            unsafe { DestroyWindow(hwnd) };
            return None;
        }
        tracing::info!("tray: host started");
        let mut message = MSG::default();
        // SAFETY: the standard message loop on the window's own thread.
        unsafe {
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        hide_icon(hwnd);
        WINDOW.store(0, Ordering::SeqCst);
        // SAFETY: as above.
        unsafe { DestroyWindow(hwnd) };
        let result = done.recv_timeout(EXIT_GRACE).ok();
        if result.is_none() {
            tracing::warn!(
                grace_s = EXIT_GRACE.as_secs(),
                reason = "bot thread still running; exiting anyway",
                "tray: exit grace over"
            );
        }
        result
    }
}
