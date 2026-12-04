//! The read-only browser setup check (`common::browser_status`; docs/browser.md#setup-status):
//! real temp files, a real local TCP listener, a fake `bsk` script; plus the report text.

use std::net::TcpListener;
use std::path::{Path, PathBuf};

use common::browser_status::{
    Bsk, Cdp, Inputs, Status, active_port_ws_url, browser_count, browsers_connected, port_of,
    probe, probe_bsk, probe_cdp,
};

/// A fake bsk printing `version` for `--version` and `status` (exit `code`) for `status --json`.
fn fake_bsk(dir: &Path, status: &str, code: i32) -> PathBuf {
    std::fs::write(dir.join("status.json"), status).unwrap();
    if cfg!(windows) {
        let path = dir.join("bsk.cmd");
        std::fs::write(
            &path,
            format!(
                "@echo off\r\nif \"%1\"==\"--version\" (echo bsk 9.9.9& exit /b 0)\r\nif not \"%BSK_AUTO_START%\"==\"0\" (echo auto start not disabled& exit /b 9)\r\ntype \"%~dp0status.json\"\r\nexit /b {code}\r\n"
            ),
        )
        .unwrap();
        path
    } else {
        let path = dir.join("bsk");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'bsk 9.9.9'; exit 0; fi\n[ \"$BSK_AUTO_START\" = 0 ] || {{ echo 'auto start not disabled'; exit 9; }}\ncat \"$(dirname \"$0\")/status.json\"\nexit {code}\n"
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn port_file_parsing_and_status_json_shapes() {
    let url = active_port_ws_url("\r\n 9222 \r\n/devtools/browser/x\r\n").unwrap();
    assert_eq!(url, "ws://127.0.0.1:9222/devtools/browser/x");
    assert_eq!(port_of(&url), Some(9222));
    assert!(active_port_ws_url("0\n/x").is_err());
    assert!(active_port_ws_url("9222\nno-slash").is_err());
    assert!(active_port_ws_url("9222").is_err());
    assert_eq!(port_of("http://x"), None);
    assert_eq!(browser_count(r#"{"browsers": [{}, {}]}"#), Some(2));
    assert_eq!(browser_count(r#"{"sessions": []}"#), None);
    assert!(browsers_connected(
        r#"{"browsers": [{"instance_id": "a"}]}"#
    ));
    assert!(!browsers_connected(r#"{"browsers": []}"#));
    assert!(!browsers_connected("not json"));
}

#[test]
fn bsk_probe_reads_version_and_daemon_with_auto_start_off() {
    let dir = tempfile::tempdir().unwrap();
    let up = fake_bsk(dir.path(), r#"{"browsers": [{"instance_id": "67ef"}]}"#, 0);
    assert_eq!(
        probe_bsk(&s(&up)),
        Bsk::Found {
            path: up.clone(),
            version: Some("bsk 9.9.9".into()),
            daemon: Ok(1)
        }
    );
    // The daemon down: bsk exits non-zero with a JSON `message`; the probe keeps that message.
    let down = tempfile::tempdir().unwrap();
    let exe = fake_bsk(
        down.path(),
        r#"{"code": null, "message": "ensure daemon is running: automatic daemon startup is disabled", "exit_code": 2}"#,
        2,
    );
    match probe_bsk(&s(&exe)) {
        Bsk::Found { daemon: Err(e), .. } => {
            assert!(e.starts_with("ensure daemon is running"), "{e}")
        }
        other => panic!("{other:?}"),
    }
    let gone = dir.path().join("nope").join("bsk.exe");
    assert_eq!(
        probe_bsk(&s(&gone)),
        Bsk::Missing {
            configured: s(&gone)
        }
    );
}

#[test]
fn cdp_probe_tells_missing_invalid_closed_and_open() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("DevToolsActivePort");
    assert_eq!(probe_cdp(&s(&file)), Cdp::Missing);
    std::fs::write(&file, "garbage").unwrap();
    assert!(matches!(probe_cdp(&s(&file)), Cdp::Invalid(_)));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(&file, format!("{port}\n/devtools/browser/x\n")).unwrap();
    assert_eq!(probe_cdp(&s(&file)), Cdp::Open(port));
    drop(listener);
    assert_eq!(probe_cdp(&s(&file)), Cdp::Closed(port));
}

fn status(transport: &str, bsk: Bsk, cdp: Cdp) -> Status {
    Status {
        transport: transport.into(),
        bsk,
        bsk_daemon: false,
        port_file: "P".into(),
        cdp,
        launch: false,
        chrome: None,
        allowed: vec!["example.com".into()],
        moli: None,
        headless_first: false,
        own_chrome: false,
    }
}

/// `[browser] own_chrome`: the owner's port does not matter; a found Chrome makes CDP ready,
/// the report says so and never asks for chrome://inspect.
#[test]
fn own_chrome_is_ready_without_the_owners_port() {
    let mut st = status(
        "cdp",
        Bsk::Missing {
            configured: String::new(),
        },
        Cdp::Missing,
    );
    st.own_chrome = true;
    st.chrome = Some(PathBuf::from("C"));
    assert_eq!(st.effective(), "cdp");
    let text = st.render();
    assert!(
        text.contains("Own Chrome: on (the bot's profile, no Allow dialog)"),
        "{text}"
    );
    assert!(!text.contains("chrome://inspect"), "{text}");
    st.chrome = None;
    assert_eq!(st.effective(), "none");
    assert!(
        st.render().contains("Fix: set [browser] chrome_path"),
        "{}",
        st.render()
    );
}

fn bsk_up(n: usize) -> Bsk {
    Bsk::Found {
        path: PathBuf::from("B"),
        version: Some(format!("bsk {}", common::browser_status::PIN.version)),
        daemon: Ok(n),
    }
}

#[test]
fn effective_transport_follows_the_tool_rules() {
    let down = Bsk::Found {
        path: PathBuf::from("B"),
        version: None,
        daemon: Err("down".into()),
    };
    assert_eq!(status("auto", bsk_up(1), Cdp::Missing).effective(), "bsk");
    assert_eq!(
        status("auto", bsk_up(0), Cdp::Open(9222)).effective(),
        "cdp"
    );
    assert_eq!(
        status("auto", down.clone(), Cdp::Missing).effective(),
        "none"
    );
    assert_eq!(status("bsk", down, Cdp::Open(9222)).effective(), "none");
    assert_eq!(status("cdp", bsk_up(1), Cdp::Missing).effective(), "none");
    let mut launch = status("cdp", bsk_up(1), Cdp::Closed(1));
    launch.launch = true;
    launch.chrome = Some(PathBuf::from("chrome.exe"));
    assert_eq!(launch.effective(), "cdp");
}

#[test]
fn render_lists_each_fact_then_the_fixes() {
    let down = Bsk::Found {
        path: PathBuf::from("C:/b/bsk.exe"),
        version: Some("bsk 0.3.3".into()),
        daemon: Err(
            "ensure daemon is running: automatic daemon startup is disabled; restore it".into(),
        ),
    };
    let mut st = status("auto", down, Cdp::Missing);
    st.allowed.clear();
    assert_eq!(
        st.render(),
        [
            "Transport: none (configured auto)",
            "bsk: bsk 0.3.3 at C:/b/bsk.exe",
            "bsk daemon: down (ensure daemon is running: automatic daemon startup is disabled)",
            "CDP: no DevToolsActivePort at P",
            "Launch: off, no Chrome found",
            "Moli: not installed (--lite falls back to the normal order)",
            "Allowed domains: none (every open/navigate is refused)",
            "Fix: update bsk to 0.4.0: `!browser install` (owner) or browser_setup install (asks the owner)",
            "Fix: start the daemon: set [browser] bsk_daemon = true (the bot keeps it running), or `bsk daemon start --foreground` in a terminal that stays open",
            "Fix: set [browser] allowed_domains (csv)",
            "Fix: or for CDP: turn on chrome://inspect/#remote-debugging, or set [browser] launch = true",
        ]
        .join("\n")
    );
    let ok = status("auto", bsk_up(2), Cdp::Open(9222)).render();
    assert!(ok.starts_with("Transport: bsk (configured auto)\n"), "{ok}");
    assert!(
        ok.contains("bsk daemon: up, 2 browser(s) connected"),
        "{ok}"
    );
    assert!(ok.contains("CDP: port 9222 listening"), "{ok}");
    assert!(!ok.contains("Fix:"), "{ok}");
    let empty = status("auto", bsk_up(0), Cdp::Closed(9222)).render();
    assert!(
        empty.contains("Fix: open Chrome with the BrowserSkill extension enabled"),
        "{empty}"
    );
    assert!(empty.contains("CDP: port 9222 closed"), "{empty}");
    let mut star = status("auto", bsk_up(2), Cdp::Open(9222));
    star.allowed = vec!["*".into()];
    let star = star.render();
    assert!(star.contains("Allowed domains: * (every host)"), "{star}");
    assert!(!star.contains("Fix:"), "{star}");
}

#[test]
fn probe_gathers_every_part_from_the_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let exe = fake_bsk(dir.path(), r#"{"browsers": []}"#, 0);
    let chrome = dir.path().join("chrome.exe");
    std::fs::write(&chrome, b"").unwrap();
    let st = probe(&Inputs {
        transport: " CDP ".into(),
        bsk_path: s(&exe),
        active_port: s(&dir.path().join("DevToolsActivePort")),
        launch: true,
        chrome_path: s(&chrome),
        allowed_domains: " .Example.com, ,b.org".into(),
        bsk_daemon: true,
        moli_path: s(&dir.path().join("no-moli.exe")),
        headless_first: true,
        own_chrome: true,
    });
    assert!(st.own_chrome);
    assert_eq!(st.transport, "cdp");
    assert_eq!(st.cdp, Cdp::Missing);
    assert_eq!(st.chrome, Some(chrome));
    assert_eq!(st.allowed, ["example.com", "b.org"]);
    assert_eq!(st.effective(), "cdp");
    assert!(st.bsk_daemon);
    assert_eq!(
        st.moli, None,
        "a configured path that is no file = not installed"
    );
    assert!(st.headless_first);
    assert!(matches!(st.bsk, Bsk::Found { daemon: Ok(0), .. }));
    assert_eq!(probe(&Inputs::default()).transport, "auto");
}

/// The pinned build (owner gate C, 2026-10-30): the release's `version.json` values, Windows x64
/// only; the install target is the found exe, else `<home>/.local/bin`.
#[test]
fn the_pin_names_one_windows_asset_and_its_target() {
    use common::browser_status::{PIN, bsk_target, pin_for_this_os, version_number};
    assert_eq!(PIN.version, "0.4.0");
    assert!(
        PIN.url
            .ends_with("/cli-v0.4.0/bsk-v0.4.0-x86_64-pc-windows-msvc.zip"),
        "{}",
        PIN.url
    );
    assert_eq!(PIN.sha256.len(), 64);
    assert!(
        PIN.sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    match pin_for_this_os() {
        Ok(pin) => assert_eq!(pin, &PIN),
        Err(e) => assert!(e.contains("install bsk by hand"), "{e}"),
    }
    assert_eq!(version_number("bsk 0.4.0"), "0.4.0");
    assert_eq!(version_number("  "), "");
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("bsk.exe");
    std::fs::write(&exe, b"x").unwrap();
    assert_eq!(bsk_target(&s(&exe)), Some(exe.clone()));
    let missing = dir.path().join("gone").join("bsk.exe");
    assert_eq!(bsk_target(&s(&missing)), Some(missing));
}

/// Moli (owner gate B, 2026-11-14): `moli` is its own effective transport; the report names the
/// found build, asks for the pinned one only when it differs, and asks for an install only when
/// the transport is `moli` (for `--lite` alone a missing Moli falls back quietly).
#[test]
fn moli_reports_its_build_and_the_install_only_when_configured() {
    use common::browser_status::{MOLI_PIN, Tool, find_moli, moli_pin_for_this_os, moli_target};
    assert_eq!(status("moli", bsk_up(0), Cdp::Missing).effective(), "moli");
    let missing = status("moli", bsk_up(1), Cdp::Missing).render();
    assert!(
        missing.contains("Moli: not installed (--lite falls back to the normal order)"),
        "{missing}"
    );
    assert!(
        missing.contains("Fix: install Moli: `!browser install moli` (owner) for Moli 1.1.24"),
        "{missing}"
    );
    let auto = status("auto", bsk_up(1), Cdp::Missing).render();
    assert!(!auto.contains("install Moli"), "{auto}");
    let mut old = status("auto", bsk_up(1), Cdp::Open(9222));
    old.moli = Some((PathBuf::from("C:/m/moli.exe"), Some("moli 1.1.20".into())));
    let old = old.render();
    assert!(
        old.contains("Moli: moli 1.1.20 at C:/m/moli.exe (--lite)"),
        "{old}"
    );
    assert!(
        old.contains("Fix: update Moli: `!browser install moli`"),
        "{old}"
    );
    let mut current = status("auto", bsk_up(1), Cdp::Open(9222));
    current.moli = Some((
        PathBuf::from("m"),
        Some(format!("moli {}", MOLI_PIN.version)),
    ));
    assert!(!current.render().contains("Fix:"), "{}", current.render());
    // The pin: one Windows x64 asset, its GitHub digest, the `moli` tool.
    assert_eq!(MOLI_PIN.tool, Tool::Moli);
    assert!(
        MOLI_PIN
            .url
            .ends_with("/v1.1.24/moli-x86_64-pc-windows-msvc.zip"),
        "{}",
        MOLI_PIN.url
    );
    assert_eq!(MOLI_PIN.sha256.len(), 64);
    match moli_pin_for_this_os() {
        Ok(pin) => assert_eq!(pin, &MOLI_PIN),
        Err(e) => assert!(e.contains("install it by hand"), "{e}"),
    }
    assert_eq!(Tool::Moli.exe_names(), ["moli.exe", "moli"]);
    assert_eq!((Tool::Moli.label(), Tool::Bsk.label()), ("moli", "bsk"));
    // A configured path wins (even before it exists: the install target).
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("tools").join("moli.exe");
    assert_eq!(find_moli(&s(&exe)), Some(exe.clone()));
    assert_eq!(moli_target(&s(&exe)), Some(exe.clone()));
    let inputs = Inputs {
        moli_path: s(&exe),
        ..Inputs::default()
    };
    assert_eq!(Tool::Moli.target(&inputs), Some(exe));
    assert_eq!(Tool::Moli.version(&dir.path().join("gone.exe")), None);
}

/// headless_first: an `auto` turn reports `moli` once Moli is found (else the normal order), the
/// Moli line says it goes first, a missing Moli asks for the install; an explicit transport wins.
#[test]
fn headless_first_reports_moli_first_and_asks_for_it() {
    let mut first = status("auto", bsk_up(1), Cdp::Open(9222));
    first.headless_first = true;
    assert_eq!(first.effective(), "bsk", "no Moli found: the normal order");
    let missing = first.render();
    assert!(missing.contains("Fix: install Moli"), "{missing}");
    first.moli = Some((PathBuf::from("C:/m/moli.exe"), Some("moli 1.1.24".into())));
    assert_eq!(first.effective(), "moli");
    let shown = first.render();
    assert!(
        shown.contains("Moli: moli 1.1.24 at C:/m/moli.exe (first; switch to chrome when needed)"),
        "{shown}"
    );
    let mut cdp = status("cdp", bsk_up(1), Cdp::Open(9222));
    cdp.headless_first = true;
    cdp.moli = first.moli.clone();
    assert_eq!(cdp.effective(), "cdp", "an explicit transport wins");
}

/// The report's install / update / supervised-daemon lines.
#[test]
fn render_points_at_the_install_and_the_supervised_daemon() {
    let none = || Bsk::Missing {
        configured: String::new(),
    };
    let missing = status("auto", none(), Cdp::Open(9222)).render();
    assert!(
        missing.contains(
            "Fix: install bsk 0.4.0: `!browser install` (owner) or browser_setup install (asks the owner)"
        ),
        "{missing}"
    );
    let cdp_only = status("cdp", none(), Cdp::Open(9222)).render();
    assert!(!cdp_only.contains("install bsk"), "{cdp_only}");
    let current = Bsk::Found {
        path: PathBuf::from("B"),
        version: Some("bsk 0.4.0".into()),
        daemon: Err("down".into()),
    };
    let mut st = status("auto", current, Cdp::Open(9222));
    st.bsk_daemon = true;
    let text = st.render();
    assert!(
        text.contains("bsk daemon: down (down), the bot restarts it"),
        "{text}"
    );
    assert!(!text.contains("Fix: update"), "{text}");
    assert!(!text.contains("Fix: start the daemon"), "{text}");
}
