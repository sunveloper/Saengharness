//! bsk install + daemon (`bot::bsk_setup`; docs/browser.md#install): the sha256 gate, the zip
//! pick, the exe swap with its rollback, the approval card, the request file, the download cap,
//! the backoff, and the supervisor restarting a dying child.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bot::bsk_setup::{
    Daemon, REQUEST_FILE, card, click_action, daemon_args, download, exe_from_zip, install_asset,
    next_backoff, outcome_text, sha256_hex, supervise, take_request,
};
use common::browser_status::{Pin, Tool};

/// A release zip holding `name` with `body`.
fn zip_of(name: &str, body: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(body).unwrap();
    zip.finish().unwrap().into_inner()
}

/// A pin for `asset` (leaked: `Pin` holds `&'static str`).
fn pin_for(asset: &[u8], version: &str) -> Pin {
    Pin {
        tool: Tool::Bsk,
        version: Box::leak(version.to_owned().into_boxed_str()),
        url: "http://unused",
        sha256: Box::leak(sha256_hex(asset).into_boxed_str()),
    }
}

/// `--version` stand-in: the exe's bytes are its version line.
fn read_version(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

#[test]
fn a_sha_mismatch_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bin").join("bsk.exe");
    let asset = zip_of("bsk.exe", b"bsk 0.4.0");
    let mut pin = pin_for(&asset, "0.4.0");
    pin.sha256 = "0000000000000000000000000000000000000000000000000000000000000000";
    let err = install_asset(&asset, &pin, &target, &read_version).unwrap_err();
    assert!(err.starts_with("sha256 mismatch: got "), "{err}");
    assert!(err.ends_with("nothing installed"), "{err}");
    assert!(!dir.path().join("bin").exists(), "no dir, no file");
}

/// `Setup::card` reads the version of an exe already at the target (a non-exe reads none); a
/// setup without a pin says why.
#[test]
fn the_setup_card_reads_the_current_exe() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("bsk.exe");
    std::fs::write(&exe, b"not an exe").unwrap();
    let pin: &'static Pin = Box::leak(Box::new(Pin {
        tool: Tool::Bsk,
        version: "0.4.0",
        url: "http://x",
        sha256: "ab",
    }));
    let setup = bot::bsk_setup::Setup {
        pin: Ok(pin),
        moli_pin: Err("no moli here".into()),
        inputs: common::browser_status::Inputs {
            bsk_path: exe.to_string_lossy().into_owned(),
            ..Default::default()
        },
        http: reqwest::Client::new(),
        daemon: None,
    };
    let msg = setup.card(Tool::Bsk, "").unwrap();
    assert!(
        msg.content.contains("`not installed` → `bsk 0.4.0`"),
        "{}",
        msg.content
    );
    let off = bot::bsk_setup::Setup {
        pin: Err("other OS".into()),
        ..setup
    };
    assert_eq!(off.card(Tool::Bsk, "").unwrap_err(), "other OS");
    assert_eq!(off.card(Tool::Moli, "").unwrap_err(), "no moli here");
}

/// Moli through the same flow: the card names Moli, its buttons carry `:moli`, the swap places
/// `moli.exe` from the versioned folder and checks its version.
#[test]
fn a_moli_pin_installs_moli_exe_and_its_card_says_moli() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("Moli").join("bin").join("moli.exe");
    let asset = zip_of(
        "moli-v1.1.24-x86_64-pc-windows-msvc/moli.exe",
        b"moli 1.1.24",
    );
    let mut pin = pin_for(&asset, "1.1.24");
    pin.tool = Tool::Moli;
    let done = install_asset(&asset, &pin, &target, &read_version).unwrap();
    assert_eq!(
        (done.version.as_str(), done.previous),
        ("moli 1.1.24", None)
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"moli 1.1.24");
    let bad = zip_of("moli.exe", b"moli 0.0.1");
    let mut wrong = pin_for(&bad, "1.1.24");
    wrong.tool = Tool::Moli;
    let err = install_asset(&bad, &wrong, &target, &read_version).unwrap_err();
    assert!(err.starts_with("the new moli answered"), "{err}");
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"moli 1.1.24",
        "old one back"
    );
    let msg = card(&pin, &target, Some("moli 1.1.20"), "");
    assert!(
        msg.content.starts_with(
            "🧩 **Install Moli (headless browser)** — needs approval\n`moli 1.1.20` → `moli 1.1.24`"
        ),
        "{}",
        msg.content
    );
    let twilight_model::channel::message::Component::ActionRow(row) = &msg.components[0] else {
        panic!("no row")
    };
    let ids: Vec<String> = row
        .components
        .iter()
        .filter_map(|c| match c {
            twilight_model::channel::message::Component::Button(b) => b.custom_id.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        ["saengharness:bsk:ok:moli", "saengharness:bsk:no:moli"]
    );
    assert_eq!(click_action(&ids[0]), Some((true, Tool::Moli)));
    assert_eq!(click_action(&ids[1]), Some((false, Tool::Moli)));
}

#[test]
fn a_fresh_install_places_the_exe() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bin").join("bsk.exe");
    let asset = zip_of("bsk.exe", b"bsk 0.4.0");
    let done = install_asset(&asset, &pin_for(&asset, "0.4.0"), &target, &read_version).unwrap();
    assert_eq!(done.path, target);
    assert_eq!(done.version, "bsk 0.4.0");
    assert_eq!(done.previous, None);
    assert_eq!(std::fs::read(&target).unwrap(), b"bsk 0.4.0");
    assert!(!dir.path().join("bin").join("bsk.exe.new").exists());
}

#[test]
fn an_update_keeps_the_old_exe_as_dot_old() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bsk.exe");
    std::fs::write(&target, b"bsk 0.3.3").unwrap();
    std::fs::write(dir.path().join("bsk.exe.old"), b"older").unwrap();
    let asset = zip_of("nested/dir/bsk.exe", b"bsk 0.4.0");
    let done = install_asset(&asset, &pin_for(&asset, "0.4.0"), &target, &read_version).unwrap();
    assert_eq!(done.previous.as_deref(), Some("bsk 0.3.3"));
    assert_eq!(std::fs::read(&target).unwrap(), b"bsk 0.4.0");
    assert_eq!(
        std::fs::read(dir.path().join("bsk.exe.old")).unwrap(),
        b"bsk 0.3.3"
    );
}

#[test]
fn a_new_exe_with_the_wrong_version_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bsk.exe");
    std::fs::write(&target, b"bsk 0.3.3").unwrap();
    let asset = zip_of("bsk.exe", b"bsk 9.9.9");
    let err = install_asset(&asset, &pin_for(&asset, "0.4.0"), &target, &read_version).unwrap_err();
    assert!(
        err.contains("expected 0.4.0 — the old one is back"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"bsk 0.3.3");
}

#[test]
fn a_zip_without_bsk_or_a_non_zip_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bsk.exe");
    let asset = zip_of("README.md", b"hi");
    let err = install_asset(&asset, &pin_for(&asset, "0.4.0"), &target, &read_version).unwrap_err();
    assert_eq!(err, "the zip holds no bsk.exe");
    assert!(!target.exists());
    assert!(
        exe_from_zip(b"not a zip", Tool::Bsk)
            .unwrap_err()
            .starts_with("not a zip")
    );
    assert_eq!(
        exe_from_zip(&zip_of("bsk", b"unix"), Tool::Bsk).unwrap(),
        b"unix"
    );
    // Moli's zip nests the exe in a versioned folder; a bsk exe is not Moli's.
    let moli_zip = zip_of("moli-v1.1.24-x86_64-pc-windows-msvc/moli.exe", b"moli");
    assert_eq!(exe_from_zip(&moli_zip, Tool::Moli).unwrap(), b"moli");
    assert_eq!(
        exe_from_zip(&moli_zip, Tool::Bsk).unwrap_err(),
        "the zip holds no bsk.exe"
    );
    assert_eq!(
        exe_from_zip(&zip_of("bsk.exe", b"x"), Tool::Moli).unwrap_err(),
        "the zip holds no moli.exe"
    );
}

#[test]
fn the_card_names_version_url_sha_and_target_and_its_buttons_parse() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let pin = Pin {
        tool: Tool::Bsk,
        version: "0.4.0",
        url: "https://x/bsk.zip",
        sha256: "ab12",
    };
    let msg = card(&pin, Path::new("C:/h/bsk.exe"), Some("bsk 0.3.3"), " why ");
    assert_eq!(
        msg.content,
        [
            "🧩 **ติดตั้ง bsk (BrowserSkill CLI)** — รออนุมัติ",
            "`bsk 0.3.3` → `bsk 0.4.0`",
            "URL: <https://x/bsk.zip>",
            "sha256: `ab12`",
            "→ `C:/h/bsk.exe`",
            "> why",
            "✅ ดาวน์โหลด + ตรวจ sha256 + ติดตั้ง (ตัวเก่าเก็บเป็น `.old`) · ❌ ไม่ติดตั้ง",
        ]
        .join("\n")
    );
    let fresh = card(&pin, Path::new("t"), None, "");
    assert!(fresh.content.contains("`not installed` → `bsk 0.4.0`"));
    assert!(!fresh.content.contains("> "));
    let twilight_model::channel::message::Component::ActionRow(row) = &msg.components[0] else {
        panic!("no row")
    };
    let ids: Vec<Option<(bool, Tool)>> = row
        .components
        .iter()
        .map(|c| match c {
            twilight_model::channel::message::Component::Button(b) => {
                click_action(b.custom_id.as_deref().unwrap())
            }
            _ => None,
        })
        .collect();
    assert_eq!(ids, [Some((true, Tool::Bsk)), Some((false, Tool::Bsk))]);
    assert_eq!(click_action("saengharness:bsk:maybe"), None);
    assert_eq!(click_action("saengharness:bsk:maybe:moli"), None);
    assert_eq!(click_action("saengharness:memory:ok"), None);
}

#[test]
fn outcome_lines_say_what_happened() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let ok = outcome_text(
        Tool::Bsk,
        &Ok(bot::bsk_setup::Installed {
            path: PathBuf::from("C:/b/bsk.exe"),
            version: "bsk 0.4.0".into(),
            previous: None,
        }),
    );
    assert_eq!(
        ok,
        "✅ Installed `bsk 0.4.0` at `C:/b/bsk.exe` (was `none`)"
    );
    assert_eq!(
        outcome_text(Tool::Bsk, &Err("boom".into())),
        "❌ bsk install failed: boom"
    );
    assert_eq!(
        outcome_text(Tool::Moli, &Err("boom".into())),
        "❌ moli install failed: boom"
    );
}

#[test]
fn a_request_file_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(take_request(dir.path()), None);
    std::fs::write(dir.path().join(REQUEST_FILE), r#"{"reason":"bsk missing"}"#).unwrap();
    assert_eq!(take_request(dir.path()).as_deref(), Some("bsk missing"));
    assert_eq!(take_request(dir.path()), None, "removed after the read");
    std::fs::write(dir.path().join(REQUEST_FILE), "garbage").unwrap();
    assert_eq!(take_request(dir.path()).as_deref(), Some(""));
}

/// Serves `body` with `status` to every request on a loopback port.
fn serve(status: &'static str, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0u8; 2048];
            let _ = stream.read(&mut scratch);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://127.0.0.1:{port}/bsk.zip")
}

/// Owner gate A 2026-11-18 (job 5640521d: a browser sub-agent the model started never had Moli):
/// at boot the bot installs the pinned Moli when a turn would start on it and none is there;
/// a Moli in place, Chrome-first settings or no pin install nothing.
#[tokio::test]
async fn boot_installs_a_missing_moli_only_when_a_turn_would_start_on_it() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("Moli").join("bin").join("moli.exe");
    let asset = zip_of("moli.exe", b"not an exe");
    let mut pin = pin_for(&asset, "1.1.24");
    pin.tool = Tool::Moli;
    pin.url = Box::leak(serve("200 OK", asset).into_boxed_str());
    let pin: &'static Pin = Box::leak(Box::new(pin));
    let setup = |transport: &str, headless_first: bool| bot::bsk_setup::Setup {
        pin: Err("bsk not used here".into()),
        moli_pin: Ok(pin),
        inputs: common::browser_status::Inputs {
            transport: transport.into(),
            headless_first,
            moli_path: target.to_string_lossy().into_owned(),
            ..Default::default()
        },
        http: reqwest::Client::new(),
        daemon: None,
    };
    // Missing + headless first: the install runs (the fake exe fails its version check).
    let line = setup("auto", true).install_moli_if_missing().await;
    let line = line.expect("a missing Moli is installed at boot");
    assert!(
        line.starts_with("❌ moli install failed: the new moli answered"),
        "{line}"
    );
    assert!(!target.exists(), "a failed install leaves nothing");
    // Chrome first: nothing to do.
    assert_eq!(setup("auto", false).install_moli_if_missing().await, None);
    assert_eq!(setup("cdp", true).install_moli_if_missing().await, None);
    // No pin for this OS: nothing to do.
    let no_pin = bot::bsk_setup::Setup {
        moli_pin: Err("other OS".into()),
        ..setup("moli", true)
    };
    assert_eq!(no_pin.install_moli_if_missing().await, None);
    // A Moli in place: nothing to do.
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"x").unwrap();
    assert_eq!(setup("auto", true).install_moli_if_missing().await, None);
}

#[tokio::test]
async fn download_returns_the_body_and_names_http_errors() {
    let http = reqwest::Client::new();
    let url = serve("200 OK", b"zipbytes".to_vec());
    assert_eq!(download(&http, &url).await.unwrap(), b"zipbytes");
    let url = serve("404 Not Found", Vec::new());
    let err = download(&http, &url).await.unwrap_err();
    assert!(err.contains("HTTP 404"), "{err}");
    let err = download(&http, "http://127.0.0.1:1/x").await.unwrap_err();
    assert!(err.starts_with("download http://127.0.0.1:1/x: "), "{err}");
}

#[test]
fn backoff_doubles_to_its_cap_and_resets_after_a_healthy_run() {
    let s = Duration::from_secs;
    assert_eq!(next_backoff(s(5), s(1)), s(10));
    assert_eq!(next_backoff(s(200), s(1)), s(300));
    assert_eq!(next_backoff(s(300), s(0)), s(300));
    assert_eq!(next_backoff(s(300), s(61)), s(5));
    assert_eq!(
        daemon_args(),
        ["daemon", "start", "--foreground", "--daemon-idle", "8760h"]
    );
}

/// A fake bsk that appends one line per start and exits at once (a held daemon lock looks the
/// same): the supervisor starts it, sees it exit, and starts it again after the wake.
#[tokio::test]
async fn the_supervisor_restarts_a_dying_daemon_and_holds_while_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("starts.txt");
    let exe = if cfg!(windows) {
        let p = dir.path().join("bsk.cmd");
        std::fs::write(
            &p,
            format!(
                "@echo off\r\necho %*>>\"{}\"\r\nexit /b 2\r\n",
                log.display()
            ),
        )
        .unwrap();
        p
    } else {
        let p = dir.path().join("bsk");
        std::fs::write(
            &p,
            format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 2\n", log.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    let daemon = Daemon::new(&exe.to_string_lossy());
    let task = tokio::spawn(supervise(daemon.clone()));
    let starts = || {
        std::fs::read_to_string(&log)
            .map(|t| t.lines().count())
            .unwrap_or(0)
    };
    let wait_for = |n: usize| async move {
        for _ in 0..200 {
            if starts() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("only {} start(s), wanted {n}", starts());
    };
    wait_for(1).await;
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .trim(),
        "daemon start --foreground --daemon-idle 8760h"
    );
    daemon.resume(); // wakes the backoff sleep
    wait_for(2).await;
    daemon.stop().await;
    let held = starts();
    daemon.resume();
    wait_for(held + 1).await;
    task.abort();
    let missing = Daemon::new(&dir.path().join("none.exe").to_string_lossy());
    let task = tokio::spawn(supervise(missing));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !task.is_finished(),
        "a missing exe backs off, never ends the loop"
    );
    task.abort();
    // A file that is not a program: the spawn fails, the loop backs off.
    let text = dir.path().join("bsk.txt");
    std::fs::write(&text, b"text").unwrap();
    let task = tokio::spawn(supervise(Daemon::new(&text.to_string_lossy())));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!task.is_finished(), "a spawn error backs off");
    task.abort();
}
