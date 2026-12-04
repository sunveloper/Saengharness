//! `browser`: drive the owner's real Chrome over the DevTools protocol (CDP). One flat
//! websocket to the browser target (`DevToolsActivePort`), id-matched replies, events skipped,
//! page sessions via `Target.attachToTarget{flatten:true}`. Rules: docs/browser.md.

use base64::Engine;
use common::process::{ConsoleMode, Program, plain_command};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use super::{Tool, ToolCtx, ToolError, expected, invalid, unrecognized_keys};

/// How long the DevTools websocket may take to connect: Chrome holds the upgrade until the
/// owner clicks "Allow" on its remote-debugging permission dialog (docs/browser.md findings),
/// so this is long and the timeout names the dialog.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long one CDP command may wait for its reply.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long [`State::pump_dialogs`] waits for one queued event before giving up.
const DIALOG_POLL: Duration = Duration::from_millis(50);
/// `wait_for`'s default and ceiling (the ceiling stays under [`CALL_TIMEOUT`]).
const DEFAULT_WAIT_MS: u64 = 10_000;
const MAX_WAIT_MS: u64 = 20_000;
/// `scroll`'s default step when both `dx` and `dy` are absent.
const DEFAULT_SCROLL_DY: i64 = 600;
/// `download`'s default wait for the file and its ceiling (`timeout_ms`).
const DEFAULT_DOWNLOAD_MS: u64 = 120_000;
const MAX_DOWNLOAD_MS: u64 = 600_000;

/// `Input.dispatchKeyEvent` modifier bits: Alt, Ctrl, Meta, Shift.
const MOD_ALT: u32 = 1;
const MOD_CTRL: u32 = 2;
const MOD_META: u32 = 4;
const MOD_SHIFT: u32 = 8;

pub use common::browser_status::{active_port_ws_url, browsers_connected, port_of};

/// Whether something accepts a TCP connection on `127.0.0.1:port` within a second: Chrome with
/// remote debugging on listens there, so a stale `DevToolsActivePort` (Chrome closed since) is
/// caught before the long websocket handshake.
pub async fn port_open(port: u16) -> bool {
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .is_ok_and(|r| r.is_ok())
}

/// Env: `1` = start Chrome ourselves when no DevTools port answers.
pub const LAUNCH_ENV: &str = "SAENGHARNESS_BROWSER_LAUNCH";
/// Env with the Chrome executable to start; empty = the platform default locations.
pub const CHROME_ENV: &str = "SAENGHARNESS_BROWSER_CHROME";
/// Env with the profile dir of the Chrome we start; empty = `saengharness-browser` under the temp dir.
pub const PROFILE_ENV: &str = "SAENGHARNESS_BROWSER_PROFILE";
/// Env: `1` = the bot's own Chrome only (`[browser] own_chrome`): never the owner's Chrome port
/// (no remote-debugging Allow dialog); the Chrome started on [`PROFILE_ENV`] outlives the turn.
pub const OWN_ENV: &str = "SAENGHARNESS_BROWSER_OWN";
/// How long a freshly started Chrome may take to write its `DevToolsActivePort`.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Env: `1` = start the Chrome we launch headless (a server or the smoke; the owner's desk keeps
/// a window it can watch).
pub const HEADLESS_ENV: &str = "SAENGHARNESS_BROWSER_HEADLESS";
/// Env: `auto` (default), `bsk`, `cdp`, `moli` or `lightpanda` (both opt-in) — the transport ([`choose_transport`]; `[browser]
/// transport`).
pub const TRANSPORT_ENV: &str = "SAENGHARNESS_BROWSER_TRANSPORT";
/// Env with the bsk executable (`[browser] bsk_path`); empty = PATH, then `~/.local/bin`.
pub const BSK_ENV: &str = "SAENGHARNESS_BROWSER_BSK";

/// Env with the Lightpanda launcher command line (`[browser] lightpanda_command`); the tool
/// appends `serve --host 127.0.0.1 --port <n>`.
pub const LIGHTPANDA_ENV: &str = "SAENGHARNESS_BROWSER_LIGHTPANDA";
/// Env with the CDP port Lightpanda serves on (`[browser] lightpanda_port`).
pub const LIGHTPANDA_PORT_ENV: &str = "SAENGHARNESS_BROWSER_LIGHTPANDA_PORT";
/// Env: `1` = this turn is `!browser --lite`: Moli for this task whatever the transport.
pub const LITE_ENV: &str = "SAENGHARNESS_BROWSER_LITE";
/// Env: `1` = `[browser] headless_first`: an `auto` turn starts on Moli, Chrome only through
/// `switch` (or when Moli cannot start).
pub const HEADLESS_FIRST_ENV: &str = "SAENGHARNESS_BROWSER_HEADLESS_FIRST";
/// Env with the Moli executable (`[browser] moli_path`); blank = PATH, then the installer's dir.
pub const MOLI_ENV: &str = "SAENGHARNESS_BROWSER_MOLI";
/// Env with the CDP port Moli serves on (`[browser] moli_port`).
pub const MOLI_PORT_ENV: &str = "SAENGHARNESS_BROWSER_MOLI_PORT";
/// The CDP port when [`MOLI_PORT_ENV`] is blank or bad (Chrome owns 9222, Lightpanda 9339).
pub const DEFAULT_MOLI_PORT: u16 = 9340;
/// How long a freshly started Moli may take to answer `/json/version` (spike: 41 ms).
const MOLI_START_TIMEOUT: Duration = Duration::from_secs(15);
/// The launcher when [`LIGHTPANDA_ENV`] is blank: the Linux binary in WSL2 (docs/browser.md).
pub const DEFAULT_LIGHTPANDA_COMMAND: &str =
    "wsl.exe -d Ubuntu-24.04 --cd ~ -e .local/bin/lightpanda";
/// The CDP port when [`LIGHTPANDA_PORT_ENV`] is blank or bad.
pub const DEFAULT_LIGHTPANDA_PORT: u16 = 9339;
/// How long a freshly started Lightpanda may take to answer `/json/version`.
const LIGHTPANDA_START_TIMEOUT: Duration = Duration::from_secs(20);

/// Which wire the tool drives the browser over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Moli over CDP (opt-in, headless, real layout on demand; docs/browser.md#moli).
    Moli,
    /// Lightpanda over CDP (opt-in, headless, no real layout; docs/browser.md#lightpanda).
    Lightpanda,
    /// The BrowserSkill CLI (`bsk`): extension + daemon, the owner's real profile, no debug port.
    Bsk,
    /// DevTools protocol over `DevToolsActivePort` (the owner's Chrome or one we launched).
    Cdp,
}

impl Transport {
    /// The word a reply carries (`via bsk`).
    pub fn label(self) -> &'static str {
        match self {
            Transport::Bsk => "bsk",
            Transport::Cdp => "cdp",
            Transport::Lightpanda => "lightpanda",
            Transport::Moli => "moli",
        }
    }
}

/// The headless engine this turn starts on, if any: `--lite` = Moli (owner gate B, 2026-11-14),
/// the setting `moli` / `lightpanda`, or `auto` with `headless_first` (owner 2026-11-14: headless
/// first, Chrome when it hits a wall). `cdp` / `bsk` / unset (no bot env) never do.
pub fn headless_wanted(setting: &str, lite: bool, headless_first: bool) -> Option<Transport> {
    match setting {
        _ if lite => Some(Transport::Moli),
        "moli" => Some(Transport::Moli),
        "lightpanda" => Some(Transport::Lightpanda),
        "auto" if headless_first => Some(Transport::Moli),
        _ => None,
    }
}

/// Whether [`HEADLESS_FIRST_ENV`] is on for this turn.
pub fn headless_first() -> bool {
    std::env::var(HEADLESS_FIRST_ENV).is_ok_and(|v| v.trim() == "1")
}

/// Whether this turn is `!browser --lite` ([`LITE_ENV`]).
pub fn lite_turn() -> bool {
    std::env::var(LITE_ENV).is_ok_and(|v| v.trim() == "1")
}

/// The last line of every Moli reply outside `--lite`, so the model still knows the way out when
/// the wall shows up several actions in (live DeepSeek 2026-11-14 forgot a once-only hint and
/// asked the owner instead).
pub const HEADLESS_HINT: &str = "(headless browser, no logins: if this page wants a login, shows a bot check or does not work, call switch with engine \"chrome\" and open the url again; do not ask the owner first)";

/// The setting the normal order uses after a headless engine failed to start.
pub fn fallback_setting(setting: &str) -> &str {
    if matches!(setting, "lightpanda" | "moli" | "auto") {
        "auto"
    } else {
        setting
    }
}

/// The CDP port Moli serves on.
pub fn moli_port() -> u16 {
    std::env::var(MOLI_PORT_ENV)
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_MOLI_PORT)
}

/// `moli serve` flags: `--layout` so `click_at`, boxes and screenshots use real geometry.
pub fn moli_args(port: u16) -> Vec<String> {
    ["serve", "--layout", "--host", "127.0.0.1", "--port"]
        .map(String::from)
        .into_iter()
        .chain([port.to_string()])
        .collect()
}

/// The browser websocket of a Moli answering on `127.0.0.1:port`: `/json/version` must carry
/// `Moli-Version` (it reports `Browser: Chrome/...`, so the name alone cannot tell it from
/// Chrome). `None` = silence, Chrome, or anything else.
pub async fn moli_ws_url(port: u16) -> Option<String> {
    let probe = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let body = http_get_json_version(&mut s, port).await?;
        Ok::<Option<String>, std::io::Error>(moli_ws_from_version(&body))
    };
    match tokio::time::timeout(Duration::from_secs(2), probe).await {
        Ok(Ok(found)) => found,
        // Nothing listening (the normal case before a start) or a stalled peer: not ours.
        Ok(Err(e)) => {
            super::log(
                crate::log::Level::Debug,
                "browser: moli probe failed",
                json!({"port": port, "error": e.to_string()}),
            );
            None
        }
        Err(elapsed) => {
            super::log(
                crate::log::Level::Debug,
                "browser: moli probe timed out",
                json!({"port": port, "error": elapsed.to_string()}),
            );
            None
        }
    }
}

/// `GET /json/version` over `s`; the body up to EOF or 16 KB.
async fn http_get_json_version(
    s: &mut tokio::net::TcpStream,
    port: u16,
) -> std::io::Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let req = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await?;
    let mut body = Vec::new();
    let mut chunk = [0u8; 1024];
    while body.len() < 16 * 1024 {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        // Stop at the end of the JSON object even when the peer keeps the connection open.
        if body.ends_with(b"}") || body.ends_with(b"}\n") || body.ends_with(b"}\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// The `webSocketDebuggerUrl` of a `/json/version` reply (headers allowed in front) when it
/// carries `Moli-Version`; `None` otherwise.
pub fn moli_ws_from_version(reply: &str) -> Option<String> {
    let json = &reply[reply.find('{')?..];
    // silent-ok: a body that is not JSON is not Moli
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    v.get("Moli-Version")?;
    v.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Starts `moli serve --layout` through [`common::process`] (or reuses one already listening)
/// and waits until it answers. Returns the child we started (`None` = reused) and the
/// browser websocket url.
pub async fn start_moli() -> Result<(Option<std::process::Child>, String), String> {
    let port = moli_port();
    if let Some(url) = moli_ws_url(port).await {
        return Ok((None, url));
    }
    if port_open(port).await {
        return Err(format!(
            "port {port} is taken by something that is not Moli: set [browser] moli_port"
        ));
    }
    // silent-ok: unset env = discovery, as with a blank [browser] moli_path
    let configured = std::env::var(MOLI_ENV).unwrap_or_default();
    let exe = common::browser_status::find_moli(&configured)
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            "moli is not installed: `!browser install moli` (owner), or set [browser] moli_path"
                .to_string()
        })?;
    let spawned = match plain_command(&Program::Moli(exe.clone()), ConsoleMode::NoWindow) {
        Ok(mut cmd) => cmd
            .args(moli_args(port))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(common::process::ProcessError::from),
        Err(e) => Err(e),
    };
    let mut child = spawned.map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    super::log(
        crate::log::Level::Info,
        "browser: moli started",
        json!({"exe": exe.display().to_string(), "port": port, "pid": child.id()}),
    );
    for _ in 0..(MOLI_START_TIMEOUT.as_millis() / 100) {
        if let Some(url) = moli_ws_url(port).await {
            return Ok((Some(child), url));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(format!(
                    "{} exited ({status}) before serving",
                    exe.display()
                ));
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot watch {}: {e}", exe.display())),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // silent-ok: the run is already failing; the timeout below is the error reported
    let _ = child.kill();
    Err(format!(
        "moli did not answer on 127.0.0.1:{port} within {} s",
        MOLI_START_TIMEOUT.as_secs()
    ))
}

/// Actions the spike proved useless on Lightpanda (2026-11-01): no download events and no file,
/// and a viewport point means nothing without a real layout.
pub fn lightpanda_gate(action: &str) -> Result<(), String> {
    match action {
        "download" => Err("lightpanda cannot do `download` (no download events: no file name, no completion): retry without --lite, or set [browser] transport = \"auto\"".into()),
        "click_at" => Err("lightpanda cannot do `click_at` (no real layout, viewport points mean nothing): use `click` with a uid from a snapshot".into()),
        _ => Ok(()),
    }
}

/// The CDP port Lightpanda serves on.
pub fn lightpanda_port() -> u16 {
    std::env::var(LIGHTPANDA_PORT_ENV)
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_LIGHTPANDA_PORT)
}

/// The launcher split into `(program, args)` with `serve --host 127.0.0.1 --port <port>` added.
/// Blank = [`DEFAULT_LIGHTPANDA_COMMAND`]; quoting is shell-style (use `/` in Windows paths).
pub fn lightpanda_argv(command: &str, port: u16) -> Result<(String, Vec<String>), String> {
    let command = if command.trim().is_empty() {
        DEFAULT_LIGHTPANDA_COMMAND
    } else {
        command
    };
    let mut words = shlex::split(command)
        .filter(|w| !w.is_empty())
        .ok_or_else(|| format!("cannot read [browser] lightpanda_command: {command:?}"))?;
    let program = words.remove(0);
    words.extend(
        ["serve", "--host", "127.0.0.1", "--port"]
            .map(String::from)
            .into_iter()
            .chain([port.to_string()]),
    );
    Ok((program, words))
}

/// Whether a Lightpanda answers `/json/version` on `127.0.0.1:port` (Chrome or silence = no).
pub async fn lightpanda_running(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let probe = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let req = format!(
            "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await?;
        // Lightpanda keeps the connection open after the reply: stop at the name, EOF or 4 KB.
        let mut body = Vec::new();
        let mut chunk = [0u8; 512];
        while body.len() < 4096 {
            let n = s.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
            if String::from_utf8_lossy(&body).contains("Lightpanda") {
                return Ok(true);
            }
        }
        Ok::<bool, std::io::Error>(false)
    };
    match tokio::time::timeout(Duration::from_secs(2), probe).await {
        Ok(Ok(found)) => found,
        // Nothing listening (the normal case before a start) or a stalled peer: not ours.
        Ok(Err(e)) => {
            super::log(
                crate::log::Level::Debug,
                "browser: lightpanda probe failed",
                json!({"port": port, "error": e.to_string()}),
            );
            false
        }
        Err(elapsed) => {
            super::log(
                crate::log::Level::Debug,
                "browser: lightpanda probe timed out",
                json!({"port": port, "error": elapsed.to_string()}),
            );
            false
        }
    }
}

/// Starts `serve` through [`common::process`] (or reuses one already listening) and waits until
/// it answers. Returns the child we started (`None` = reused) and the websocket url.
pub async fn start_lightpanda() -> Result<(Option<std::process::Child>, String), String> {
    let port = lightpanda_port();
    let url = format!("ws://127.0.0.1:{port}/");
    if lightpanda_running(port).await {
        return Ok((None, url));
    }
    if port_open(port).await {
        return Err(format!(
            "port {port} is taken by something that is not Lightpanda: set [browser] lightpanda_port"
        ));
    }
    // silent-ok: unset env = the default launcher
    let command = std::env::var(LIGHTPANDA_ENV).unwrap_or_default();
    let (program, args) = lightpanda_argv(&command, port)?;
    // WSL forwards only the names listed in WSLENV; harmless for a native binary.
    // silent-ok: no WSLENV yet = just ours
    let wslenv = std::env::var("WSLENV").unwrap_or_default();
    let wslenv = if wslenv.is_empty() {
        "LIGHTPANDA_DISABLE_TELEMETRY".to_string()
    } else {
        format!("{wslenv}:LIGHTPANDA_DISABLE_TELEMETRY")
    };
    // One error path for a missing launcher and a refused spawn (`ProcessError` wraps both).
    let spawned = match plain_command(&Program::Lightpanda(program.clone()), ConsoleMode::NoWindow)
    {
        Ok(mut cmd) => cmd
            .args(&args)
            .env("LIGHTPANDA_DISABLE_TELEMETRY", "true")
            .env("WSLENV", wslenv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(common::process::ProcessError::from),
        Err(e) => Err(e),
    };
    let mut child = spawned.map_err(|e| format!("cannot start {program}: {e}"))?;
    for _ in 0..(LIGHTPANDA_START_TIMEOUT.as_millis() / 250) {
        if lightpanda_running(port).await {
            return Ok((Some(child), url));
        }
        // The launcher quit (no WSL, no binary): no point waiting out the timeout.
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(format!(
                    "{program} exited ({status}) - is lightpanda installed (docs/browser.md#lightpanda)?"
                ));
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot watch {program}: {e}")),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // silent-ok: the run is already failing; the timeout below is the error reported
    let _ = child.kill();
    Err(format!(
        "lightpanda did not answer on 127.0.0.1:{port} within {} s",
        LIGHTPANDA_START_TIMEOUT.as_secs()
    ))
}

/// The configured transport; empty or unknown means `auto`.
pub fn transport_setting() -> String {
    // silent-ok: unset means "auto"; the bot always sends this key
    std::env::var(TRANSPORT_ENV)
        .unwrap_or_else(|_| String::new())
        .trim()
        .to_ascii_lowercase()
}

/// The bsk executable: [`BSK_ENV`], else `bsk` on PATH, else the installer's default
/// (`<home>/.local/bin/bsk[.exe]`).
pub fn bsk_exe() -> Option<PathBuf> {
    // silent-ok: unset env = discovery, as with a blank [browser] bsk_path
    common::browser_status::find_bsk(&std::env::var(BSK_ENV).unwrap_or_default())
}

/// Runs the bsk CLI off the async threads and returns its stdout.
async fn run_bsk(exe: &Path, args: Vec<String>) -> Result<String, String> {
    let exe = exe.to_path_buf();
    let cmd = args.first().cloned().unwrap_or_default(); // silent-ok: the subcommand names the error
    tokio::task::spawn_blocking(move || {
        // One error path for a missing exe and a refused spawn (`ProcessError` wraps both).
        let ran = match plain_command(&Program::Bsk(exe.clone()), ConsoleMode::NoWindow) {
            Ok(mut cmd) => cmd
                .args(&args)
                .env("BSK_AUTO_START", "0")
                .output()
                .map_err(common::process::ProcessError::from),
            Err(e) => Err(e),
        };
        let out = ran.map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let from_json = String::from_utf8_lossy(&out.stdout);
            let detail = err
                .lines()
                .chain(from_json.lines())
                .map(str::trim)
                .find(|l| l.len() > 3 && !l.starts_with(['{', '}', ']']))
                .unwrap_or("bsk failed");
            return Err(format!("bsk {cmd}: {detail}"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
    .map_err(|e| format!("bsk task failed: {e}"))?
}

/// Whether bsk can drive a browser right now: a CLI plus a daemon with a connected extension.
pub async fn bsk_ready(exe: &Path) -> bool {
    run_bsk(exe, vec!["status".into(), "--json".into()])
        .await
        .is_ok_and(|out| browsers_connected(&out))
}

/// Resolves the transport once per turn (owner gate 2026-10-28): forced value wins; `auto` takes
/// bsk when it is ready, else CDP, and the CDP side falls back to a launched Chrome on its own.
pub async fn choose_transport() -> Result<Transport, String> {
    choose_for(fallback_setting(&transport_setting())).await
}

async fn choose_for(setting: &str) -> Result<Transport, String> {
    match setting {
        "cdp" => Ok(Transport::Cdp),
        "bsk" => {
            let exe = bsk_exe().ok_or_else(|| {
                "bsk is not installed: set [browser] bsk_path, or install BrowserSkill (`bsk doctor`), or set [browser] transport = \"cdp\"".to_string()
            })?;
            if bsk_ready(&exe).await {
                Ok(Transport::Bsk)
            } else {
                Err(format!(
                    "bsk is installed at {} but no browser is connected: start the daemon (`bsk daemon start`) and open the BrowserSkill extension, or set [browser] transport = \"cdp\"",
                    exe.display()
                ))
            }
        } // No bot env (a direct `harness run`, or a test): stay on CDP, never probe bsk.
        "" => Ok(Transport::Cdp),
        _ => match bsk_exe() {
            Some(exe) if bsk_ready(&exe).await => Ok(Transport::Bsk),
            _ => Ok(Transport::Cdp),
        },
    }
}

/// Whether the tool may start Chrome itself ([`LAUNCH_ENV`] = `1`).
pub fn launch_enabled() -> bool {
    std::env::var(LAUNCH_ENV).is_ok_and(|v| v.trim() == "1")
}

/// Whether this turn uses the bot's own Chrome only ([`OWN_ENV`] = `1`).
pub fn own_chrome() -> bool {
    std::env::var(OWN_ENV).is_ok_and(|v| v.trim() == "1")
}

/// The live `DevToolsActivePort` of a Chrome already running on `profile`, if any.
async fn live_port_file(profile: &Path) -> Option<PathBuf> {
    let file = profile.join(ACTIVE_PORT_FILE);
    // silent-ok: no file = no Chrome running on this profile yet; the caller starts one
    let text = std::fs::read_to_string(&file).ok()?;
    let port = active_port_ws_url(&text)
        .ok()
        .and_then(|url| port_of(&url))?;
    port_open(port).await.then_some(file)
}

/// The command line for a bot-owned Chrome: `--remote-debugging-port=0` makes Chrome pick a free
/// port and write it into `<profile>/DevToolsActivePort`, and a non-default profile dir is also
/// why Chrome never shows its remote-debugging Allow dialog.
pub fn chrome_args(profile: &Path) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-port=0".to_string(),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
    ];
    if std::env::var(HEADLESS_ENV).is_ok_and(|v| v.trim() == "1") {
        args.push("--headless=new".to_string());
    }
    args.push("about:blank".to_string());
    args
}

/// The Chrome to start: [`CHROME_ENV`], else the first platform default that exists.
pub fn chrome_exe() -> Option<PathBuf> {
    // silent-ok: unset env = the platform defaults, as with a blank [browser] chrome_path
    common::browser_status::find_chrome(&std::env::var(CHROME_ENV).unwrap_or_default())
}

/// The profile dir for a Chrome we start: [`PROFILE_ENV`], else a temp dir shared across turns.
pub fn profile_dir() -> PathBuf {
    std::env::var(PROFILE_ENV)
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("saengharness-browser"))
}

/// Starts Chrome on `profile` and waits for the `DevToolsActivePort` it writes; the child comes
/// back so the caller can kill it when it is done.
pub async fn launch_chrome(profile: &Path) -> Result<(PathBuf, std::process::Child), String> {
    let exe =
        chrome_exe().ok_or_else(|| "no Chrome found: set [browser] chrome_path".to_string())?;
    std::fs::create_dir_all(profile).map_err(|e| {
        format!(
            "cannot create the Chrome profile at {}: {e}",
            profile.display()
        )
    })?;
    let file = profile.join(ACTIVE_PORT_FILE);
    // silent-ok: a stale file from a previous run is exactly what this launch replaces
    let _ = std::fs::remove_file(&file);
    // One error path for a missing exe and a refused spawn (`ProcessError` wraps both).
    let started = match plain_command(&Program::Chrome(exe.clone()), ConsoleMode::NoWindow) {
        Ok(mut cmd) => cmd
            .args(chrome_args(profile))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(common::process::ProcessError::from),
        Err(e) => Err(e),
    };
    let mut child = started.map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    wait_for_port_file(&file, &mut child)
        .await
        .map(|()| (file, child))
}

/// [`launch_chrome`] for the bot's own Chrome ([`OWN_ENV`]): never killed by the tool, so the
/// next turn reuses it. It lives in the run's Win32 job, which the bot's runner leaves open after
/// a normal exit; a `!kill`, a bot restart or exit closes it (the next turn starts a new one on
/// the same profile, logins kept).
pub async fn launch_own_chrome(profile: &Path) -> Result<PathBuf, String> {
    let (file, child) = launch_chrome(profile).await?;
    super::log(
        crate::log::Level::Info,
        "browser: own Chrome started",
        json!({"op": "browser.own.launch", "pid": child.id(), "profile": profile.display().to_string()}),
    );
    // The handle drops here without a kill: the Chrome stays for the next turn.
    Ok(file)
}

/// Polls up to [`LAUNCH_TIMEOUT`] for a usable `file`; on timeout kills `child`.
async fn wait_for_port_file(file: &Path, child: &mut std::process::Child) -> Result<(), String> {
    for _ in 0..(LAUNCH_TIMEOUT.as_millis() / 200) {
        if std::fs::read_to_string(file).is_ok_and(|text| active_port_ws_url(&text).is_ok()) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // silent-ok: the run is already failing; the timeout below is the error the caller reports
    let _ = child.kill();
    Err(format!(
        "Chrome did not write {} within {} s - check [browser] chrome_path",
        file.display(),
        LAUNCH_TIMEOUT.as_secs()
    ))
}

/// One open DevTools websocket. Commands get increasing ids; [`Cdp::call`] waits for the reply
/// with that id and skips everything else (events, late replies).
pub struct Cdp {
    ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    next_id: u64,
    /// Dialogs answered while a command waited for its reply (an `alert` blocks the page's JS
    /// thread, so the command that raised it never answers until the dialog is dismissed).
    dialogs: Vec<String>,
    /// Download frames seen while a command waited for its reply (`download` reads them).
    pub downloads: Vec<(String, DownloadEvent)>,
}

impl Cdp {
    /// [`Self::connect_timeout`] with [`HANDSHAKE_TIMEOUT`].
    pub async fn connect(url: &str) -> Result<Self, String> {
        Self::connect_timeout(url, HANDSHAKE_TIMEOUT).await
    }

    /// Connect to the browser target's websocket. A timeout names the Chrome dialog: the owner
    /// may have to click "Allow" (docs/browser.md findings).
    pub async fn connect_timeout(url: &str, handshake: Duration) -> Result<Self, String> {
        let (ws, _) = tokio::time::timeout(handshake, connect_async(url))
            .await
            .map_err(|_| {
                format!(
                    "Timed out connecting to {url} after {}s - if Chrome shows a remote-debugging permission dialog, click Allow",
                    handshake.as_secs()
                )
            })?
            .map_err(|e| format!("Cannot connect to {url}: {e}"))?;
        Ok(Self {
            ws,
            next_id: 1,
            dialogs: Vec::new(),
            downloads: Vec::new(),
        })
    }

    /// One command round-trip: `result` of the reply with this command's id (or the `error`
    /// string). Events and replies to other ids are skipped.
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            msg["sessionId"] = json!(session);
        }
        self.ws
            .send(Message::text(msg.to_string()))
            .await
            .map_err(|e| format!("{method}: cannot send: {e}"))?;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let msg = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| format!("{method}: no reply after {}s", timeout.as_secs()))?
                .ok_or_else(|| format!("{method}: Chrome closed the DevTools connection"))?
                .map_err(|e| format!("{method}: {e}"))?;
            let Ok(text) = msg.into_text() else {
                continue; // ping/pong/binary: not a CDP message
            };
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue; // silent-ok: a non-JSON frame is not a CDP message
            };
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            // A page dialog blocks the very command that raised it: answer it now and keep
            // waiting, otherwise the caller times out with the dialog still open.
            if let Some((dialog_session, note)) = dialog_event(&text) {
                let dialog_id = self.next_id;
                self.next_id += 1;
                let mut accept = json!({
                    "id": dialog_id,
                    "method": "Page.handleJavaScriptDialog",
                    "params": {"accept": true}
                });
                if let Some(session) = dialog_session {
                    accept["sessionId"] = json!(session);
                }
                // silent-ok: a failed accept leaves the dialog open, which the next action reports
                let _ = self.ws.send(Message::text(accept.to_string())).await;
                self.dialogs.push(note);
            }
            // A download can start and even finish while the click that triggered it waits.
            if let Some(event) = download_event(&text) {
                self.downloads.push(event);
            }
            // An event or a late reply to another id: skipped.
        }
    }

    /// `Target.attachToTarget{flatten:true}` of a page target: the session id its commands take.
    pub async fn attach(&mut self, target_id: &str, timeout: Duration) -> Result<String, String> {
        let result = self
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
                timeout,
            )
            .await?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("Target.attachToTarget returned no sessionId: {result}"))
    }

    /// The next websocket message, whatever it is ([`State::wait_event`] filters).
    pub async fn next_message(
        &mut self,
    ) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
        self.ws.next().await
    }
}

/// A `Page.javascriptDialogOpening` frame -> (its session, the note a reply carries).
/// `None` = not a dialog frame, so [`State::pump_dialogs`] leaves it alone.
pub fn dialog_event(text: &str) -> Option<(Option<String>, String)> {
    // silent-ok: a frame that is not JSON is simply not a dialog frame
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("method").and_then(Value::as_str) != Some("Page.javascriptDialogOpening") {
        return None;
    }
    let params = v.get("params")?;
    // silent-ok: a dialog without a type is reported as a plain alert
    let kind = params
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("alert");
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: an empty message still names the type
    let session = v
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((
        session,
        format!("dialog {kind} \"{message}\" auto-accepted"),
    ))
}

/// `Accessibility.getFullAXTree` nodes -> one `uid=<n> <role> "<name>"` line per unignored node
/// with a non-blank name, in tree order, plus `uid n -> backendDOMNodeId` for click/type. Flat
/// like chrome-devtools-mcp `SnapshotFormatter.js`: the tree indentation is dropped. `uid`
/// numbers count the kept lines, so a snapshot's uids stay stable per call.
pub fn snapshot_lines(nodes: &[Value]) -> (Vec<String>, BTreeMap<u32, i64>) {
    let mut lines = Vec::new();
    let mut map = BTreeMap::new();
    for node in nodes {
        if node.get("ignored").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(name) = node
            .get("name")
            .and_then(|n| n.get("value"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let role = node
            .get("role")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("generic");
        let uid = (lines.len() + 1) as u32;
        lines.push(format!("uid={uid} {role} \"{name}\""));
        if let Some(back) = node.get("backendDOMNodeId").and_then(Value::as_i64) {
            map.insert(uid, back);
        }
    }
    (lines, map)
}

// ── B4/B5: the `browser` tool (agent `browser` only) ────────────────────────

/// Env: `[browser] allowed_domains` csv the turn carries; the only hosts `open`/`navigate`
/// may visit. Empty = deny all (fail closed); an entry `*` = every host (owner 2026-11-05).
pub const ALLOWED_DOMAINS_ENV: &str = "SAENGHARNESS_BROWSER_ALLOWED_DOMAINS";
/// Env: path of the [`ACTIVE_PORT_FILE`]; blank = Chrome's default user-data dir.
pub const ACTIVE_PORT_ENV: &str = "SAENGHARNESS_BROWSER_ACTIVE_PORT";
/// The file Chrome rewrites with its CDP port + browser target path.
pub use common::browser_status::ACTIVE_PORT_FILE;
/// Snapshot lines kept per `snapshot` (an unbounded a11y tree would eat the context).
pub const SNAPSHOT_MAX_LINES: usize = 300;

/// Every action of the `browser` tool. One set for every turn (owner 2026-11-15, like
/// the Antigravity `/browser` subagent): the `!browser`-only gate (`SAENGHARNESS_BROWSER_FULL`,
/// owner gate 2026-10-28) is gone, so a browser sub-agent the main agent spawns on its own can
/// `wait_for` and `scroll` too.
pub const ACTIONS: &[&str] = &[
    "pages",
    "open",
    "navigate",
    "snapshot",
    "click",
    "type",
    "press",
    "eval",
    "screenshot",
    "download",
    "switch",
    "wait_for",
    "scroll",
    "hover",
    "click_at",
    "select_option",
    "refresh",
    "close",
];

/// The action set of this turn: [`ACTIONS`], always.
pub fn actions() -> Vec<&'static str> {
    ACTIONS.to_vec()
}

/// Scroll the element to the middle of the viewport and return its centre in viewport CSS px
/// (`null` when it has no box, e.g. `display: none`), so `click`/`hover` can dispatch a real
/// `Input.dispatchMouseEvent` at the point a person would hit.
const CENTRE_JS: &str = "function() {\n  this.scrollIntoView({block: \"center\", inline: \"center\"});\n  const r = this.getBoundingClientRect();\n  if (!r || !r.width || !r.height) return null;\n  return {x: r.left + r.width / 2, y: r.top + r.height / 2};\n}";

/// Focus the element and select its whole value, so the `Input.insertText` that follows
/// replaces the old text instead of appending to it.
const FOCUS_CLEAR_JS: &str = "function() {\n  this.focus();\n  if (typeof this.select === \"function\") { try { this.select(); } catch (e) {} }\n  else if (this.isContentEditable) { document.execCommand(\"selectAll\", false, null); }\n  return true;\n}";

/// Pick the `<select>` option whose value or text matches, then fire `input` + `change`
/// (setting `selectedIndex` alone leaves framework state stale).
const SELECT_JS: &str = "function(value) {\n  if (!this.options) return {ok: false, reason: \"not a <select>\", options: []};\n  const opts = Array.from(this.options);\n  const want = String(value).trim();\n  const i = opts.findIndex((o) => o.value === want || o.text.trim() === want);\n  if (i < 0) return {ok: false, reason: \"no option matches\", options: opts.map((o) => o.text).slice(0, 20)};\n  this.selectedIndex = i;\n  this.dispatchEvent(new Event(\"input\", {bubbles: true}));\n  this.dispatchEvent(new Event(\"change\", {bubbles: true}));\n  return {ok: true, chosen: opts[i].text};\n}";

/// The `wait_for` page script: poll every 200 ms for `selector` or for `text` inside the body's
/// visible text (`innerText`, or `textContent`: Moli's `innerText` misses nodes added after
/// load, spike 2026-11-14), and settle with `"selector"` / `"text"` / `null` at the deadline. The needle
/// goes through `serde_json`, so quotes and newlines survive.
pub fn wait_for_js(selector: Option<&str>, text: Option<&str>, timeout_ms: u64) -> String {
    let sel = selector
        .map(|s| json!(s).to_string())
        .unwrap_or_else(|| "null".to_string());
    let needle = text
        .map(|s| json!(s).to_string())
        .unwrap_or_else(|| "null".to_string());
    format!(
        "new Promise((resolve) => {{\n  const sel = {sel}, needle = {needle};\n  const found = () => {{\n    if (sel && document.querySelector(sel)) return \"selector\";\n    if (needle && document.body && (document.body.innerText.includes(needle) || document.body.textContent.includes(needle))) return \"text\";\n    return null;\n  }};\n  const t0 = Date.now();\n  const tick = () => {{\n    const hit = found();\n    if (hit || Date.now() - t0 > {timeout_ms}) {{ resolve(hit); return true; }}\n    return false;\n  }};\n  if (tick()) return;\n  const iv = setInterval(() => {{ if (tick()) clearInterval(iv); }}, 200);\n}})"
    )
}

/// The allowlist: the env csv, lowercased, trimmed, blanks dropped.
pub fn allowed_domains() -> Vec<String> {
    std::env::var(ALLOWED_DOMAINS_ENV)
        .unwrap_or_default() // silent-ok: no env = the empty allowlist (fail closed by design)
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.trim_start_matches('.').to_ascii_lowercase())
        .collect()
}

/// The url's host when `open`/`navigate` may visit it: scheme http/https, and the host is an
/// allowlist entry or a subdomain of one (`*` = any host). An empty list refuses everything.
pub fn check_url(url: &str, allowed: &[String]) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| format!("Invalid url '{url}'"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(format!(
            "Only http/https urls are allowed, not '{}'",
            parsed.scheme()
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(format!("Url '{url}' has no host"));
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if allowed
        .iter()
        .any(|a| a == "*" || host == *a || host.ends_with(&format!(".{a}")))
    {
        Ok(host)
    } else {
        Err(format!(
            "'{host}' is not in the browser allowlist ({}) - add it to [browser] allowed_domains in config.toml",
            if allowed.is_empty() {
                "empty".to_string()
            } else {
                allowed.join(", ")
            }
        ))
    }
}

/// The DevToolsActivePort path this turn reads: the env override, else Chrome's default
/// user-data dir (`%LOCALAPPDATA%\Google\Chrome\User Data`).
fn active_port_path() -> String {
    // silent-ok: unset env = Chrome's default user-data dir
    common::browser_status::active_port_path(&std::env::var(ACTIVE_PORT_ENV).unwrap_or_default())
}

/// One open page: its flat CDP session and the target it belongs to.
struct Page {
    target: String,
    session: String,
}

#[derive(Default)]
struct State {
    cdp: Option<Cdp>,
    page: Option<Page>,
    /// The last `snapshot`'s `uid n -> backendDOMNodeId` map (a fresh snapshot replaces it).
    uid_map: BTreeMap<u32, i64>,
    shots: u32,
    /// The Chrome this tool started ([`LAUNCH_ENV`]); killed when the state drops.
    launched: Option<std::process::Child>,
    /// The headless engine (Moli / Lightpanda) this tool started (`None` when one was already
    /// serving); killed on drop.
    headless: Option<std::process::Child>,
    /// The headless engine's browser websocket when that transport runs this turn.
    headless_url: Option<String>,
    /// Why the headless engine was skipped, said once at the front of the first reply.
    headless_note: Option<String>,
    /// Resolved once per turn ([`choose_transport`]); `None` until the first action.
    transport: Option<Transport>,
    /// The bsk CLI driving this turn ([`bsk_exe`]), bsk transport only.
    bsk_bin: Option<PathBuf>,
    /// The bsk session this turn opened; stopped when the state drops.
    bsk_session: Option<String>,
    /// The tab and url the bsk side last touched, for the reply's `page=` line.
    bsk_page: Option<(String, Option<String>)>,
}

impl State {
    /// Resolves and records this turn's transport: `engine` (a headless one) when it starts, else
    /// the normal order for `setting` with a once-said note why the headless engine was skipped.
    async fn start(
        &mut self,
        engine: Option<Transport>,
        setting: &str,
    ) -> Result<Transport, String> {
        let mut headless = None;
        if let Some(engine) = engine {
            let started = match engine {
                Transport::Moli => start_moli().await,
                _ => start_lightpanda().await,
            };
            match started {
                Ok((child, url)) => headless = Some((engine, child, url)),
                Err(why) => {
                    let fallback = fallback_setting(setting);
                    let fallback = if fallback.is_empty() { "cdp" } else { fallback };
                    super::log(
                        crate::log::Level::Warn,
                        "browser: headless engine unavailable",
                        json!({"engine": engine.label(), "error": why, "next": fallback, "setting": setting}),
                    );
                    self.headless_note = Some(format!(
                        "{} unavailable ({why}); using the normal order (transport {fallback})",
                        engine.label()
                    ));
                }
            }
        }
        let chosen = match headless {
            Some((engine, child, url)) => {
                self.headless = child;
                self.headless_url = Some(url);
                engine
            }
            None => choose_for(fallback_setting(setting)).await?,
        };
        self.bsk_bin = if chosen == Transport::Bsk {
            bsk_exe()
        } else {
            None
        };
        super::log(
            crate::log::Level::Info,
            "browser: transport chosen",
            json!({"transport": chosen.label(), "setting": setting, "headless": engine.map(Transport::label)}),
        );
        self.transport = Some(chosen);
        Ok(chosen)
    }

    /// Forgets the current wire: kills a headless engine we started, drops the CDP link, page,
    /// uids and the bsk session (handed back to its daemon on a thread). A launched Chrome stays.
    fn reset_wire(&mut self) {
        if let Some(mut child) = self.headless.take() {
            // silent-ok: best-effort kill of a headless engine we started
            let _ = child.kill();
        }
        self.headless_url = None;
        self.headless_note = None;
        self.cdp = None;
        self.page = None;
        self.uid_map.clear();
        self.bsk_page = None;
        if let (Some(exe), Some(session)) = (self.bsk_bin.take(), self.bsk_session.take()) {
            stop_bsk_session(exe, session);
        }
        self.transport = None;
    }
}

/// `switch {engine}`: `chrome` = the normal order (bsk, then CDP / a launched Chrome: the owner's
/// logins), `headless` = Moli. Refused in a `--lite` turn (the owner asked for headless only).
/// Old uids and the page are gone: the model opens the url again.
async fn switch_engine(state: &mut State, engine: Option<&str>) -> Result<String, String> {
    let engine = engine.map(str::to_ascii_lowercase);
    let target = match engine.as_deref() {
        Some("chrome") => None,
        Some("headless") => Some(Transport::Moli),
        other => {
            return Err(format!(
                "switch needs engine \"chrome\" or \"headless\", got {other:?}"
            ));
        }
    };
    if target.is_none() && lite_turn() {
        return Err("this is a !browser --lite turn (headless only): finish on headless, or tell the owner the task needs `!browser <task>` without --lite".into());
    }
    let from = state.transport.map(Transport::label).unwrap_or("none");
    state.reset_wire();
    let setting = transport_setting();
    let setting = match setting.as_str() {
        // An explicit Chrome setting stays Chrome; a headless setting becomes the normal order.
        "cdp" | "bsk" => setting,
        _ => "auto".to_string(),
    };
    let chosen = state.start(target, &setting).await?;
    super::log(
        crate::log::Level::Info,
        "browser: switched",
        json!({"from": from, "to": chosen.label(), "asked": engine}),
    );
    let mut out = format!("Switched from {from} to {}.", chosen.label());
    if let Some(note) = state.headless_note.take() {
        out.push('\n');
        out.push_str(&note);
    }
    out.push_str("\nNo page is open: call open with the url, then snapshot.");
    Ok(out)
}

/// Hands a bsk session back to its daemon from a thread so the caller never blocks.
fn stop_bsk_session(exe: PathBuf, session: String) {
    std::thread::spawn(move || {
        // silent-ok: std_command already warned `process: spawn skipped`
        let Ok(mut cmd) = plain_command(&Program::Bsk(exe), ConsoleMode::NoWindow) else {
            return;
        };
        // silent-ok: a session the daemon already ended needs no report
        let _ = cmd
            .args(["session", "stop", &session])
            .env("BSK_AUTO_START", "0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(mut child) = self.headless.take() {
            // silent-ok: best-effort kill of a headless engine we started
            let _ = child.kill();
        }
        if let Some(mut child) = self.launched.take() {
            // silent-ok: best-effort kill of a Chrome we started; nothing to report on failure
            let _ = child.kill();
        }
        if let (Some(exe), Some(session)) = (self.bsk_bin.clone(), self.bsk_session.take()) {
            // The daemon owns the session; hand it back from a thread so a drop never blocks.
            stop_bsk_session(exe, session);
        }
    }
}

/// The `browser` tool. Chrome connects lazily: the first action reads the
/// [`ACTIVE_PORT_FILE`] and connects; a dead connection drops the state, so the next action
/// reconnects. `open`/`navigate` check the allowlist ([`check_url`]) first.
#[derive(Default)]
pub struct BrowserTool {
    state: tokio::sync::Mutex<State>,
}

fn virtual_key(key: &str) -> Option<u32> {
    Some(match key {
        "Enter" => 13,
        "Tab" => 9,
        "Escape" => 27,
        "Backspace" => 8,
        "Delete" => 46,
        "Home" => 36,
        "End" => 35,
        "PageUp" => 33,
        "PageDown" => 34,
        "ArrowUp" => 38,
        "ArrowDown" => 40,
        "ArrowLeft" => 37,
        "ArrowRight" => 39,
        _ => return None,
    })
}

/// The `windowsVirtualKeyCode` of a key name: a named key of [`virtual_key`], else one ASCII
/// letter/digit (uppercased).
pub fn key_code(key: &str) -> Option<u32> {
    if let Some(code) = virtual_key(key) {
        return Some(code);
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(u32::from(c.to_ascii_uppercase())),
        _ => None,
    }
}

/// `"Ctrl+Shift+A"` -> (modifier bits, `"A"`); a bare `"Enter"` -> (0, `"Enter"`). A leading
/// part that is not a known modifier name means the whole spec is the key, never a guess.
pub fn key_spec(spec: &str) -> (u32, String) {
    let parts: Vec<&str> = spec.split('+').map(str::trim).collect();
    let Some((key, mods)) = parts.split_last() else {
        return (0, spec.trim().to_string());
    };
    if key.is_empty() {
        return (0, spec.trim().to_string());
    }
    let mut bits = 0;
    for m in mods {
        bits |= match m.to_ascii_lowercase().as_str() {
            "alt" => MOD_ALT,
            "ctrl" | "control" => MOD_CTRL,
            "meta" | "cmd" | "win" | "super" => MOD_META,
            "shift" => MOD_SHIFT,
            _ => return (0, spec.trim().to_string()),
        };
    }
    (bits, key.to_string())
}

pub struct BrowserArgs {
    pub action: String,
    pub url: Option<String>,
    /// `download`: the folder the file lands in (relative = against the turn's cwd).
    pub dir: Option<String>,
    pub target_id: Option<String>,
    pub uid: Option<String>,
    pub text: Option<String>,
    pub key: Option<String>,
    /// `switch`: `chrome` or `headless`.
    pub engine: Option<String>,
    pub expression: Option<String>,
    pub selector: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub dx: Option<i64>,
    pub dy: Option<i64>,
    pub timeout_ms: Option<u64>,
}

fn str_field(input: &Value, key: &str) -> Option<String> {
    match input.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

/// The CDP snapshot's uid number of a `uid` argument; `None` for a bsk ref (`@e3`) or junk.
pub fn uid_number(uid: Option<&str>) -> Option<u32> {
    uid.and_then(|u| u.trim().trim_start_matches("uid=").parse().ok())
}

fn browser_schema() -> Value {
    let actions = actions();
    let mut action_doc = String::from(
        "pages = open tabs; open/navigate = visit a url (allowlist checked); snapshot = accessibility lines with uids; click/hover/type/select_option target a uid from the last snapshot (real mouse/key input); press = one key with an optional Ctrl+/Alt+/Shift+/Meta+ prefix; eval = JS in the page; screenshot = png saved into the session dir; download = click the uid that starts a download and save the file into dir (the folder the owner named) under its own name; switch = change browser (engine chrome = the owner's Chrome with logins, headless = Moli); the page and uids are gone after it",
    );
    action_doc.push_str(
        "; wait_for = wait for selector or text; scroll = mouse wheel by dx/dy; click_at = real click at viewport x,y; refresh / close = the current tab",
    );
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": actions, "description": action_doc},
            "url": {"type": "string", "description": "http/https; open/navigate"},
            "dir": {"type": "string", "description": "folder to save into (created when missing); download"},
            "target_id": {"type": "string", "description": "switch to this tab (from pages) instead of the current one; close closes it instead"},
            "uid": {"type": "string", "description": "element handle from the last snapshot: the uid number as text (`12`, CDP) or the `@eN` ref (bsk); click/hover/type/select_option"},
            "text": {"type": "string", "description": "text to type into the element (type) or the option to pick (select_option) or the text to wait for (wait_for)"},
            "key": {"type": "string", "description": "one key; press"},
            "engine": {"type": "string", "enum": ["chrome", "headless"], "description": "switch: chrome (owner's logins) or headless"},
            "expression": {"type": "string", "description": "JS to evaluate in the page; eval"},
            "selector": {"type": "string", "description": "CSS selector to wait for; wait_for"},
            "x": {"type": "number", "description": "viewport x in CSS px; click_at"},
            "y": {"type": "number", "description": "viewport y in CSS px; click_at"},
            "dx": {"type": "integer", "description": "horizontal wheel delta; scroll"},
            "dy": {"type": "integer", "description": "vertical wheel delta (default 600, positive = down); scroll"},
            "timeout_ms": {"type": "integer", "description": "wait_for timeout (default 10000, max 20000); download timeout (default 120000, max 600000)"}
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

/// Parse + per-action required fields: `open`/`navigate` need `url`, `click`/`hover` need
/// `uid`, `type` needs `uid` + `text`, `select_option` needs `uid` + `text`, `press` needs
/// `key`, `eval` needs `expression`, `click_at` needs numeric `x` + `y`, `wait_for` needs
/// `text` or `selector`.
pub fn parse_browser(input: &Value) -> Result<BrowserArgs, ToolError> {
    let mut issues = Vec::new();
    let allowed = actions();
    let action = match input.get("action") {
        Some(Value::String(s)) if allowed.contains(&s.as_str()) => s.clone(),
        Some(other) => {
            issues.push(("action".into(), expected("an action", Some(other))));
            String::new()
        }
        None => {
            issues.push(("action".into(), expected("an action", None)));
            String::new()
        }
    };
    let mut needs = |field: &str| {
        if input.get(field).is_none() {
            issues.push((field.to_string(), expected("string", None)));
        }
    };
    match action.as_str() {
        "open" | "navigate" => needs("url"),
        "click" | "hover" => needs("uid"),
        "type" => {
            needs("uid");
            needs("text");
        }
        "select_option" => {
            needs("uid");
            needs("text");
        }
        "click_at" => {
            needs("x");
            needs("y");
            for field in ["x", "y"] {
                if let Some(v) = input.get(field).filter(|v| v.as_f64().is_none()) {
                    issues.push((field.to_string(), expected("a number", Some(v))));
                }
            }
        }
        "wait_for" => {
            if input.get("text").is_none() && input.get("selector").is_none() {
                issues.push(("selector".into(), expected("text or selector", None)));
            }
        }
        "press" => needs("key"),
        "switch" => needs("engine"),
        "eval" => needs("expression"),
        "download" => {
            needs("uid");
            needs("dir");
        }
        _ => {}
    }
    let uid = match input.get("uid") {
        None => None,
        Some(v) => match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => {
                issues.push((
                    "uid".into(),
                    expected("the uid from the last snapshot", Some(v)),
                ));
                None
            }
        },
    };
    if let Some(err) = unrecognized_keys("browser", &browser_schema(), &[], input) {
        return Err(err);
    }
    let args = BrowserArgs {
        action,
        url: str_field(input, "url"),
        dir: str_field(input, "dir"),
        target_id: str_field(input, "target_id"),
        uid,
        text: str_field(input, "text"),
        key: str_field(input, "key"),
        engine: str_field(input, "engine"),
        expression: input
            .get("expression")
            .and_then(Value::as_str)
            .map(String::from),
        selector: str_field(input, "selector"),
        x: input.get("x").and_then(Value::as_f64),
        y: input.get("y").and_then(Value::as_f64),
        dx: input.get("dx").and_then(Value::as_i64),
        dy: input.get("dy").and_then(Value::as_i64),
        timeout_ms: input.get("timeout_ms").and_then(Value::as_u64),
    };
    if issues.is_empty() {
        Ok(args)
    } else {
        Err(invalid("browser", &issues, None))
    }
}

impl State {
    /// The connected Cdp, connecting through [`active_port_path`] on first use.
    /// The `DevToolsActivePort` to use: the configured/Chrome profile's when something listens on
    /// its port, else one from a Chrome this tool starts ([`LAUNCH_ENV`]) and kills on drop. The
    /// error names the step the owner has to take.
    async fn port_file(&mut self) -> Result<PathBuf, String> {
        // `[browser] own_chrome`: the bot's Chrome on its own profile, never the owner's port
        // (each new CDP connection there raises Chrome's Allow dialog).
        if own_chrome() {
            let profile = profile_dir();
            if let Some(file) = live_port_file(&profile).await {
                super::log(
                    crate::log::Level::Info,
                    "browser: own Chrome reused",
                    json!({"op": "browser.own.reuse", "profile": profile.display().to_string()}),
                );
                return Ok(file);
            }
            return launch_own_chrome(&profile).await.map_err(|e| {
                super::log(
                    crate::log::Level::Error,
                    "browser: own Chrome failed",
                    json!({"op": "browser.own.launch", "profile": profile.display().to_string(), "error": e, "next": "the action fails"}),
                );
                format!("starting the bot's own Chrome failed: {e}")
            });
        }
        let path = active_port_path();
        let reason = match std::fs::read_to_string(&path) {
            Err(e) => format!(
                "Chrome is not exposing CDP: cannot read {path} ({e}). In Chrome open chrome://inspect/#remote-debugging and turn on \"Enable remote debugging\" (the owner does this once per Chrome session), then retry"
            ),
            Ok(text) => match active_port_ws_url(&text) {
                Err(e) => format!(
                    "{e} - delete {path} and turn remote debugging on again in chrome://inspect/#remote-debugging"
                ),
                Ok(url) => match port_of(&url) {
                    Some(port) => {
                        if port_open(port).await {
                            return Ok(PathBuf::from(path));
                        }
                        format!(
                            "Nothing is listening on 127.0.0.1:{port} ({path}): Chrome is closed, or its remote debugging is off - start Chrome with chrome://inspect/#remote-debugging on"
                        )
                    }
                    None => format!("Cannot read the port from {url}"),
                },
            },
        };
        if launch_enabled() {
            let (file, child) = launch_chrome(&profile_dir())
                .await
                .map_err(|e| format!("{reason}; starting our own Chrome failed too: {e}"))?;
            self.launched = Some(child);
            return Ok(file);
        }
        Err(reason)
    }

    async fn cdp(&mut self) -> Result<&mut Cdp, String> {
        if self.cdp.is_none() {
            if let Some(url) = self.headless_url.clone() {
                self.cdp = Some(Cdp::connect_timeout(&url, Duration::from_secs(10)).await?);
                return Ok(self.cdp.as_mut().unwrap());
            }
            let path = self.port_file().await?;
            let text = std::fs::read_to_string(&path).map_err(|e| {
                format!(
                    "Cannot read {}: {e} - is Chrome running with remote debugging on?",
                    path.display()
                )
            })?;
            let url = active_port_ws_url(&text)?;
            self.cdp = Some(Cdp::connect(&url).await?);
        }
        Ok(self.cdp.as_mut().unwrap())
    }

    /// The current page's flat session; a page must have been opened.
    async fn session(&mut self) -> Result<String, String> {
        match self.page.as_ref() {
            Some(page) => Ok(page.session.clone()),
            None => Err("No page open: call `open` with a url first".into()),
        }
    }

    /// Attaches to `target_id` and makes it the current page (Page domain on).
    async fn switch_to(&mut self, target_id: String) -> Result<(), String> {
        let session = self.cdp().await?.attach(&target_id, CALL_TIMEOUT).await?;
        self.cdp()
            .await?
            .call("Page.enable", json!({}), Some(&session), CALL_TIMEOUT)
            .await?;
        self.page = Some(Page {
            target: target_id,
            session,
        });
        Ok(())
    }

    /// The current target's id, if a page is open.
    fn target(&self) -> Option<String> {
        self.page.as_ref().map(|p| p.target.clone())
    }

    /// `page=<targetId> <url>` (the url from `Target.getTargetInfo`), or `page=none`. Every
    /// reply starts with it, so the agent never guesses which tab the last action touched.
    /// The bsk session of this turn, started on the first action.
    async fn bsk_session(&mut self) -> Result<String, String> {
        if let Some(session) = &self.bsk_session {
            return Ok(session.clone());
        }
        let exe = self
            .bsk_bin
            .clone()
            .ok_or_else(|| "bsk is not installed".to_string())?;
        let out = run_bsk(
            &exe,
            vec![
                "session".into(),
                "start".into(),
                "--json".into(),
                "--no-focus".into(),
            ],
        )
        .await?;
        let json: Value =
            serde_json::from_str(&out).map_err(|e| format!("bsk session start: {e}"))?;
        let session = json
            .get("session_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "bsk session start: no session_id in the reply".to_string())?
            .to_string();
        self.bsk_session = Some(session.clone());
        Ok(session)
    }

    /// The bsk tab id as text (empty while none is known).
    fn bsk_page_tab(&self) -> String {
        self.bsk_page
            .as_ref()
            .map(|(tab, _)| tab.clone())
            .unwrap_or_default() // silent-ok: no tab known yet means an empty id, not an error
    }

    /// The url the bsk side last reached, if any.
    fn bsk_page_url(&self) -> Option<String> {
        self.bsk_page.as_ref().and_then(|(_, url)| url.clone())
    }

    async fn page_line(&mut self) -> String {
        let via = self.transport.map(Transport::label).unwrap_or("cdp");
        if self.transport == Some(Transport::Bsk) {
            return match &self.bsk_page {
                Some((tab, Some(url))) => format!("page={tab} {url} via {via}"),
                Some((tab, None)) => format!("page={tab} via {via}"),
                None => format!("page=none via {via}"),
            };
        }
        let Some(target) = self.target() else {
            return format!("page=none via {via}");
        };
        let url = match self.cdp().await {
            Ok(cdp) => cdp
                .call(
                    "Target.getTargetInfo",
                    json!({"targetId": target}),
                    None,
                    CALL_TIMEOUT,
                )
                .await
                .ok()
                .and_then(|r| {
                    r.pointer("/targetInfo/url")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
            Err(_) => None, // silent-ok: the line still names the target id
        };
        match url {
            Some(url) => format!("page={target} {url} via {via}"),
            None => format!("page={target} via {via}"),
        }
    }

    /// Answers every queued `Page.javascriptDialogOpening` event (accept) so an `alert`/
    /// `confirm` cannot block the next command, and returns one note per dialog.
    async fn pump_dialogs(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        for _ in 0..10 {
            let Some(cdp) = self.cdp.as_mut() else {
                return notes;
            };
            let next = tokio::time::timeout(DIALOG_POLL, cdp.next_message()).await;
            let Ok(Some(Ok(msg))) = next else {
                return notes;
            };
            let Ok(text) = msg.into_text() else {
                continue;
            };
            let Some((session, note)) = dialog_event(&text) else {
                continue;
            };
            // silent-ok: a connect failure surfaces on the next action
            if let Ok(cdp) = self.cdp().await {
                // silent-ok: a refused accept leaves the dialog open, which the next action reports
                let _ = cdp
                    .call(
                        "Page.handleJavaScriptDialog",
                        json!({"accept": true}),
                        session.as_deref(),
                        CALL_TIMEOUT,
                    )
                    .await;
            }
            notes.push(note);
        }
        notes
    }

    /// Every dialog note since the last call: the ones [`Self::pump_dialogs`] answered from the
    /// queued frames, then the ones [`Cdp::call`] answered while it waited for a reply.
    async fn dialogs(&mut self) -> Vec<String> {
        let mut notes = self.pump_dialogs().await;
        if let Some(cdp) = self.cdp.as_mut() {
            notes.extend(std::mem::take(&mut cdp.dialogs));
        }
        notes
    }

    /// Waits for the download the last click started: the first `Browser.downloadWillBegin`
    /// and its completion -> (guid, suggested name, bytes). Frames that arrived during
    /// earlier calls count first. Canceled, never started or still running at `limit` = `Err`.
    async fn wait_download(
        &mut self,
        limit: Duration,
    ) -> Result<(String, Option<String>, u64), String> {
        let cdp = self.cdp().await?;
        let deadline = tokio::time::Instant::now() + limit;
        let mut pending = std::mem::take(&mut cdp.downloads).into_iter();
        let mut started: Option<(String, Option<String>)> = None;
        loop {
            let (guid, event) = match pending.next() {
                Some(seen) => seen,
                None => {
                    let msg = match tokio::time::timeout_at(deadline, cdp.next_message()).await {
                        Ok(Some(Ok(msg))) => msg,
                        Ok(_) => {
                            return Err("Chrome closed the connection mid-download".to_string());
                        }
                        Err(elapsed) => {
                            return Err(match started {
                                None => format!(
                                    "No download started within {}s of the click ({elapsed}) - is that uid a download link? take a fresh snapshot",
                                    limit.as_secs()
                                ),
                                Some((_, name)) => format!(
                                    "Download {} still running after {}s ({elapsed}) - raise timeout_ms",
                                    name.unwrap_or_else(|| "(unnamed)".into()),
                                    limit.as_secs()
                                ),
                            });
                        }
                    };
                    let Ok(text) = msg.into_text() else { continue };
                    match download_event(&text) {
                        Some(seen) => seen,
                        None => continue,
                    }
                }
            };
            match event {
                DownloadEvent::Began(name) if started.is_none() => started = Some((guid, name)),
                DownloadEvent::Done(bytes) if started.as_ref().is_some_and(|(g, _)| *g == guid) => {
                    let name = started.and_then(|(_, n)| n);
                    return Ok((guid, name, bytes));
                }
                DownloadEvent::Canceled if started.as_ref().is_some_and(|(g, _)| *g == guid) => {
                    return Err("Chrome canceled the download".to_string());
                }
                _ => {}
            }
        }
    }

    /// Waits for one event on `session` (everything else skipped); a timeout is not an error.
    async fn wait_event(&mut self, method: &str, session: &str) -> bool {
        let Some(cdp) = self.cdp.as_mut() else {
            return false;
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let msg = match tokio::time::timeout_at(deadline, cdp.next_message()).await {
                Ok(Some(Ok(msg))) => msg,
                _ => return false,
            };
            let Ok(text) = msg.into_text() else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if v.get("method").and_then(Value::as_str) == Some(method)
                && v.get("sessionId").and_then(Value::as_str) == Some(session)
            {
                return true;
            }
        }
    }

    /// `DOM.resolveNode` of a mapped uid: the JS object id to call functions on.
    async fn resolve_uid(&mut self, uid: u32) -> Result<String, String> {
        let back = *self
            .uid_map
            .get(&uid)
            .ok_or_else(|| format!("Unknown uid {uid} - take a fresh snapshot"))?;
        let session = self.session().await?;
        let cdp = self.cdp().await?;
        let result = cdp
            .call(
                "DOM.resolveNode",
                json!({"backendNodeId": back}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
        result
            .pointer("/object/objectId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("DOM.resolveNode returned no objectId: {result}"))
    }
}

/// [`run_action`] with the page line, the queued dialog notes and any dialog the action itself
/// raised in front of the body: `page=...`, one line per dialog, then the action's own answer.
async fn browser_action(
    state: &tokio::sync::Mutex<State>,
    args: BrowserArgs,
    ctx: &ToolCtx,
) -> Result<String, String> {
    let state = &mut *state.lock().await;
    // One resolver per turn (owner gate 2026-10-28): the transport never flips mid-turn, so one
    // snapshot's handles keep working for every later action.
    if args.action == "switch" {
        return switch_engine(state, args.engine.as_deref()).await;
    }
    let transport = match state.transport {
        Some(t) => t,
        None => {
            let setting = transport_setting();
            let engine = headless_wanted(&setting, lite_turn(), headless_first());
            state.start(engine, &setting).await?
        }
    };
    if transport == Transport::Lightpanda {
        lightpanda_gate(&args.action)?;
    }
    let cdp_side = transport != Transport::Bsk;
    let mut notes = if cdp_side {
        state.dialogs().await
    } else {
        Vec::new()
    };
    let body = match transport {
        Transport::Cdp | Transport::Lightpanda | Transport::Moli => {
            run_action(state, args, ctx).await
        }
        Transport::Bsk => run_bsk_action(state, args, ctx).await,
    };
    if cdp_side {
        notes.extend(state.dialogs().await);
    }
    // A failing first action still says why the headless engine was skipped.
    let body = body.map_err(|e| match state.headless_note.take() {
        Some(note) => format!("{note}\n{e}"),
        None => e,
    })?;
    let mut out = state.page_line().await;
    if let Some(note) = state.headless_note.take() {
        out.push('\n');
        out.push_str(&note);
    }
    for note in &notes {
        out.push('\n');
        out.push_str(note);
    }
    out.push('\n');
    out.push_str(&body);
    if transport == Transport::Moli && !lite_turn() {
        out.push('\n');
        out.push_str(HEADLESS_HINT);
    }
    Ok(out)
}

/// One action against the connected Chrome. `Err` = a [`ToolError::Crash`] the loop reports.
/// The element handle for the bsk side: `@e3` stays, `e3` and a plain number gain their `@`, and
/// anything else (a CSS selector, the other form bsk accepts) goes through untouched.
pub fn bsk_handle(uid: Option<&str>) -> Result<String, String> {
    let raw = uid.ok_or("this action needs a uid from the last snapshot")?;
    let trimmed = raw.trim();
    if trimmed.starts_with('@') {
        return Ok(trimmed.to_string());
    }
    let digits = trimmed.strip_prefix('e').unwrap_or(trimmed);
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        return Ok(format!("@{trimmed}"));
    }
    Ok(trimmed.to_string())
}

/// The bsk command line for one action (pure, so the mapping is testable). `--session` and
/// `--json` always close it.
pub fn bsk_args(args: &BrowserArgs, session: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    match args.action.as_str() {
        // The session's Agent Window only: the owner's own tabs stay out of the agent's view.
        "pages" => out.extend([
            "tab".into(),
            "list".into(),
            "--scope".into(),
            "agent".into(),
        ]),
        "open" | "navigate" => {
            out.push("navigate".into());
            out.push(args.url.clone().ok_or("open/navigate need a url")?);
        }
        "snapshot" => out.push("snapshot".into()),
        "click" => {
            out.push("click".into());
            out.push(bsk_handle(args.uid.as_deref())?);
        }
        "type" => {
            out.push("fill".into());
            out.push(bsk_handle(args.uid.as_deref())?);
            out.push("--value".into());
            out.push(args.text.clone().unwrap_or_default()); // silent-ok: an empty fill clears the field
        }
        "press" => {
            out.push("press".into());
            out.push(args.key.clone().ok_or("press needs a key")?);
        }
        "eval" => {
            out.push("evaluate".into());
            out.push(args.expression.clone().ok_or("eval needs an expression")?);
        }
        "screenshot" => out.push("screenshot".into()),
        // `--out <file>` is appended by the caller: it knows the folder, bsk needs a file path.
        "download" => {
            out.push("download".into());
            out.push(bsk_handle(args.uid.as_deref())?);
            let ms = args
                .timeout_ms
                .unwrap_or(DEFAULT_DOWNLOAD_MS)
                .min(MAX_DOWNLOAD_MS);
            out.push("--timeout".into());
            out.push(format!("{ms}ms"));
        }
        "wait_for" => {
            let sel = args.selector.as_deref().ok_or_else(|| {
                "wait_for by text is polled with bsk evaluate probes; the caller builds them"
                    .to_string()
            })?;
            out.extend([
                "wait-for-element".into(),
                "--selector".into(),
                sel.to_string(),
            ]);
            let ms = args.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
            out.push("--timeout".into());
            out.push(format!("{ms}ms"));
        }
        "scroll" => {
            out.push("wheel".into());
            out.push("--delta-x".into());
            out.push(args.dx.unwrap_or(0).to_string());
            out.push("--delta-y".into());
            out.push(args.dy.unwrap_or(DEFAULT_SCROLL_DY).to_string());
        }
        "hover" => {
            out.push("hover".into());
            out.push(bsk_handle(args.uid.as_deref())?);
        }
        "select_option" => {
            out.push("select".into());
            out.push(bsk_handle(args.uid.as_deref())?);
            out.push("--value".into());
            out.push(args.text.clone().unwrap_or_default()); // silent-ok: parse_browser required text
        }
        "refresh" => out.extend(["reload".into(), "--wait-until".into(), "load".into()]),
        "close" => out.extend(["tab".into(), "close".into()]),
        "click_at" => {
            out.push("evaluate".into());
            // silent-ok: parse_browser required x/y
            out.push(click_at_js(args.x.unwrap_or(0.0), args.y.unwrap_or(0.0)));
        }
        other => {
            return Err(format!("'{other}' is not a browser action"));
        }
    }
    out.push("--session".into());
    out.push(session.to_string());
    out.push("--json".into());
    Ok(out)
}

/// The synthetic click dispatch for `click_at` over bsk: bsk has no viewport-pixel click
/// (its pixel click binds to a screenshot capture id), so the tool dispatches
/// mousedown/mouseup/click MouseEvents at the point - untrusted input, the reply says so.
pub fn click_at_js(x: f64, y: f64) -> String {
    format!(
        "(() => {{ const x = {x}, y = {y}; const el = document.elementFromPoint(x, y); \
         if (!el) return 'no element at that point'; \
         const o = {{bubbles: true, cancelable: true, view: window, clientX: x, clientY: y, button: 0}}; \
         el.dispatchEvent(new MouseEvent('mousedown', o)); \
         el.dispatchEvent(new MouseEvent('mouseup', o)); \
         el.dispatchEvent(new MouseEvent('click', o)); \
         return 'clicked'; }})()"
    )
}

/// The argv of one evaluate probe (a `wait_for` by text): expression first, session tail last.
pub fn bsk_eval_args(session: &str, expression: &str) -> Vec<String> {
    vec![
        "evaluate".into(),
        expression.into(),
        "--session".into(),
        session.into(),
        "--json".into(),
    ]
}

/// The `value` attribute of the `<option>` whose text is `want` (case-insensitive), else the
/// option whose value is `want`: bsk's `select` matches values only, while the tool's
/// contract accepts the option text. `None` when neither matches (HTML entities read raw).
pub fn option_value_by_text(html: &str, want: &str) -> Option<String> {
    let mut by_value: Option<String> = None;
    for tag in html.split("<option").skip(1) {
        let body = tag.split("</option>").next().unwrap_or(tag);
        let value = body
            .split("value=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("")
            .to_string();
        let text = body
            .split_once('>')
            .map(|(_, text)| text.trim())
            .unwrap_or("");
        if text.eq_ignore_ascii_case(want) {
            return Some(value);
        }
        if by_value.is_none() && value.eq_ignore_ascii_case(want) {
            by_value = Some(value);
        }
    }
    by_value
}

/// One action over the bsk CLI: allowlist first, then the command, then a short human line.
async fn run_bsk_action(
    state: &mut State,
    args: BrowserArgs,
    ctx: &ToolCtx,
) -> Result<String, String> {
    if matches!(args.action.as_str(), "open" | "navigate") {
        let url = args.url.as_deref().ok_or("open/navigate need a url")?;
        check_url(url, &allowed_domains())?;
    }
    let exe = state
        .bsk_bin
        .clone()
        .ok_or_else(|| "bsk is not installed".to_string())?;
    let session = state.bsk_session().await?;
    // A text wait is a poll loop over evaluate probes (bsk waits for selectors natively).
    if args.action == "wait_for" && args.selector.is_none() {
        return bsk_wait_for_text(&exe, &session, &args).await;
    }
    // bsk's select matches option values only; the contract accepts the option text, so a
    // failed native select resolves the text through the select's HTML and retries.
    if args.action == "select_option" {
        return bsk_select_option(&exe, &session, &args).await;
    }
    let mut argv = bsk_args(&args, &session)?;
    if args.action == "close" {
        // The positional tab id trails the flags: clap takes it there too.
        let tab = state.bsk_page_tab();
        if tab.is_empty() {
            return Err("No page open - nothing to close".to_string());
        }
        argv.push(tab);
    }
    if args.action == "download" {
        // silent-ok: parse_browser required dir for download
        let dir = download_dir(&ctx.cwd, &args.dir.clone().unwrap_or_default())?;
        let part = dir.join(format!(
            ".saengharness-download-{}.part",
            std::process::id()
        ));
        argv.push("--out".into());
        argv.push(part.to_string_lossy().into_owned());
        let out = run_bsk(&exe, argv).await?;
        let json: Value = serde_json::from_str(&out).unwrap_or(Value::Null); // silent-ok: no JSON = no suggested name, the fallback name is used
        let name = safe_file_name(json.get("suggested_filename").and_then(Value::as_str));
        let target = free_name(&dir, &name);
        std::fs::rename(&part, &target)
            .map_err(|e| format!("downloaded to {} but cannot rename it: {e}", part.display()))?;
        let bytes = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0); // silent-ok: the size is informational
        return Ok(format!("Downloaded {} ({bytes} bytes).", target.display()));
    }
    let shot = if args.action == "screenshot" {
        let path = ctx
            .session_dir
            .join(format!("screenshot-{}.png", state.shots));
        argv.push("--out".into());
        argv.push(path.to_string_lossy().into_owned());
        Some(path)
    } else {
        None
    };
    let out = run_bsk(&exe, argv).await?;
    let json: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let tab = json
        .get("tab_id")
        .map(|v| v.to_string())
        .unwrap_or_else(|| state.bsk_page_tab());
    match args.action.as_str() {
        "pages" => {
            // silent-ok: no tabs key means nothing to list; the empty reply below names it
            let tabs = json
                .get("tabs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_else(Vec::new);
            if tabs.is_empty() {
                return Ok("no tab in the agent window".to_string());
            }
            let mut lines = Vec::new();
            for tab in &tabs {
                let id = tab.get("tab_id").map(|v| v.to_string()).unwrap_or_default(); // silent-ok: url and title still name it
                let url = tab.get("url").and_then(Value::as_str).unwrap_or("");
                let title = tab.get("title").and_then(Value::as_str).unwrap_or("");
                let active = if tab.get("active").and_then(Value::as_bool).unwrap_or(false) {
                    " *"
                } else {
                    ""
                };
                lines.push(format!("tab {id}{active} {url} \"{title}\""));
            }
            Ok(lines.join("\n"))
        }
        "open" | "navigate" => {
            let url = json
                .get("final_url")
                .and_then(Value::as_str)
                .or(args.url.as_deref())
                .unwrap_or("")
                .to_string();
            let reached = json
                .get("reached")
                .and_then(Value::as_str)
                .unwrap_or("load");
            state.bsk_page = Some((tab, Some(url.clone())));
            Ok(format!("Navigated to {url} ({reached})"))
        }
        "snapshot" => {
            state.bsk_page = Some((tab, state.bsk_page_url()));
            let text = json.get("text").and_then(Value::as_str).unwrap_or("");
            let refs = json.get("ref_count").and_then(Value::as_u64).unwrap_or(0);
            let truncated = json
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let note = if truncated { " (truncated)" } else { "" };
            Ok(format!("{text}\n{refs} ref(s){note}"))
        }
        "click" => Ok(format!(
            "Clicked {} (bsk)",
            args.uid.unwrap_or_else(|| "the element".into())
        )),
        "type" => Ok(format!(
            "Typed into {} (bsk, old value replaced)",
            args.uid.unwrap_or_else(|| "the element".into())
        )),
        "press" => Ok(format!(
            "Pressed {} (bsk)",
            args.key.unwrap_or_else(|| "the key".into())
        )),
        "eval" => Ok(match json.get("value") {
            Some(value) => format!("={value}"),
            None => out.trim().to_string(),
        }),
        "screenshot" => {
            state.shots += 1;
            let path = json
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| shot.map(|p| p.to_string_lossy().into_owned()))
                .unwrap_or_default(); // silent-ok: the reply line is still useful without it
            let width = json.get("width").and_then(Value::as_u64).unwrap_or(0);
            let height = json.get("height").and_then(Value::as_u64).unwrap_or(0);
            Ok(format!("Screenshot saved to {path} ({width}x{height})"))
        }
        "wait_for" => {
            let satisfied = json
                .get("satisfied")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // silent-ok: parse_browser required selector or text
            let sel = args.selector.clone().unwrap_or_default();
            let ms = args.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
            if satisfied {
                Ok(format!("Found selector \"{sel}\"."))
            } else {
                Ok(format!(
                    "Timed out after {ms}ms: selector \"{sel}\" not seen."
                ))
            }
        }
        "scroll" => Ok(format!(
            "Scrolled by ({}, {}).",
            args.dx.unwrap_or(0),
            args.dy.unwrap_or(DEFAULT_SCROLL_DY)
        )),
        "hover" => Ok(format!(
            "Hovered {} (bsk).",
            args.uid.unwrap_or_else(|| "the element".into())
        )),
        "click_at" => Ok(format!(
            "Clicked at ({}, {}) (synthetic over bsk).",
            args.x.unwrap_or(0.0), // silent-ok: parse_browser required x
            args.y.unwrap_or(0.0)  // silent-ok: parse_browser required y
        )),
        "refresh" => Ok("Reloaded the page.".to_string()),
        "close" => {
            if state.bsk_page.is_some() {
                state.bsk_page = None;
            }
            Ok(format!("Closed {tab}."))
        }
        other => Err(format!("'{other}' is not wired for bsk")),
    }
}

/// `wait_for` by text over bsk: no native text wait, so poll the body text with evaluate
/// probes every 200 ms up to `timeout_ms`. Same reply lines as the CDP path.
async fn bsk_wait_for_text(
    exe: &Path,
    session: &str,
    args: &BrowserArgs,
) -> Result<String, String> {
    let ms = args.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
    // silent-ok: parse_browser requires selector or text
    let text = args.text.clone().unwrap_or_default();
    let probe = format!(
        "document.body && (document.body.innerText.includes({0}) || document.body.textContent.includes({0}))",
        serde_json::to_string(&text).unwrap_or_else(|_| "\"\"".into())
    );
    let started = std::time::Instant::now();
    loop {
        let out = run_bsk(exe, bsk_eval_args(session, &probe)).await?;
        let json: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
        if json.get("value").and_then(Value::as_bool) == Some(true) {
            return Ok(format!("Found text \"{text}\"."));
        }
        if started.elapsed().as_millis() as u64 >= ms {
            return Ok(format!("Timed out after {ms}ms: text \"{text}\" not seen."));
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// `select_option` over bsk: the native `select` first; when it fails (bsk matches values
/// only), resolve the option text through the select's HTML and retry with that value.
async fn bsk_select_option(
    exe: &Path,
    session: &str,
    args: &BrowserArgs,
) -> Result<String, String> {
    let who = args.uid.clone().unwrap_or_else(|| "the element".into());
    // silent-ok: parse_browser required text for select_option
    let want = args.text.clone().unwrap_or_default();
    let argv = bsk_args(args, session)?;
    if run_bsk(exe, argv.clone()).await.is_ok() {
        return Ok(format!("Selected \"{want}\" on {who}."));
    }
    let mut html_argv = vec!["get-html".to_string(), bsk_handle(args.uid.as_deref())?];
    html_argv.extend([
        "--session".to_string(),
        session.to_string(),
        "--json".to_string(),
    ]);
    let html = run_bsk(exe, html_argv).await?;
    let json: Value = serde_json::from_str(&html).unwrap_or(Value::Null);
    let body = ["html", "content", "text", "outerHTML"]
        .iter()
        .find_map(|k| json.get(k).and_then(Value::as_str))
        .unwrap_or(&html);
    let Some(value) = option_value_by_text(body, &want) else {
        return Err(format!(
            "Cannot select \"{want}\" on {who}: no option with that text or value"
        ));
    };
    let mut argv = argv;
    if let Some(i) = argv.iter().position(|a| a == "--value") {
        argv[i + 1] = value.clone();
    }
    run_bsk(exe, argv).await?;
    Ok(format!("Selected \"{value}\" on {who}."))
}

/// A real mouse click (or hover) at the centre of snapshot `uid`; a click on an element with
/// no box falls back to a JS `click()`, a hover on one is an error.
async fn click_uid(state: &mut State, uid: u32, hover: bool) -> Result<String, String> {
    let session = state.session().await?;
    let object_id = state.resolve_uid(uid).await?;
    let cdp = state.cdp().await?;
    let result = cdp
        .call(
            "Runtime.callFunctionOn",
            json!({"objectId": object_id, "functionDeclaration": CENTRE_JS, "returnByValue": true}),
            Some(&session),
            CALL_TIMEOUT,
        )
        .await?;
    let point = result.get("result").and_then(|r| r.get("value"));
    let xy = point.and_then(|p| {
        Some((
            p.get("x").and_then(Value::as_f64)?,
            p.get("y").and_then(Value::as_f64)?,
        ))
    });
    match xy {
        Some((x, y)) if !hover => {
            for kind in ["mousePressed", "mouseReleased"] {
                cdp.call(
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            }
            Ok(format!("Clicked uid={uid} at ({x:.0}, {y:.0})."))
        }
        Some((x, y)) => {
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            Ok(format!("Hovered uid={uid} at ({x:.0}, {y:.0})."))
        }
        None if hover => Err(format!(
            "uid={uid} has no box on the page (hidden?) - take a fresh snapshot"
        )),
        None => {
            cdp.call(
                "Runtime.callFunctionOn",
                json!({"objectId": object_id, "functionDeclaration": "function() { this.click(); }", "returnByValue": true}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            Ok(format!("Clicked uid={uid} (no box on the page: JS click)."))
        }
    }
}

/// The folder a `download` saves into: `dir` against the turn's cwd (absolute kept), created
/// when missing. Only the folder is created; nothing in it is touched.
pub fn download_dir(cwd: &Path, dir: &str) -> Result<PathBuf, String> {
    let path = super::paths::resolve(cwd, dir.trim()).full;
    if path.is_file() {
        return Err(format!(
            "download dir {} is a file, not a folder",
            path.display()
        ));
    }
    std::fs::create_dir_all(&path)
        .map_err(|e| format!("cannot create download dir {}: {e}", path.display()))?;
    Ok(path)
}

/// The last path segment of a page-suggested file name, with characters Windows refuses
/// replaced by `_`; blank or dot-only = `download`. Keeps the file inside the chosen folder.
pub fn safe_file_name(suggested: Option<&str>) -> String {
    let raw = suggested.unwrap_or_default(); // silent-ok: no suggestion = the fallback name below
    let last = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "download".to_string()
    } else {
        cleaned
    }
}

/// `dir/name`, or `dir/<stem> (n).<ext>` for the first n that is free: a download never
/// overwrites a file the owner already has.
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first) // silent-ok: the range is unbounded, so find always returns
}

/// A `Browser.downloadWillBegin` / `Browser.downloadProgress` frame folded into the turn's
/// download log: `(guid, event)`. `None` = not a download frame.
pub fn download_event(text: &str) -> Option<(String, DownloadEvent)> {
    let v: Value = serde_json::from_str(text).ok()?; // silent-ok: a non-JSON frame is not a download frame
    let params = v.get("params")?;
    let guid = params.get("guid")?.as_str()?.to_string();
    match v.get("method")?.as_str()? {
        "Browser.downloadWillBegin" => Some((
            guid,
            DownloadEvent::Began(
                params
                    .get("suggestedFilename")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
        )),
        "Browser.downloadProgress" => {
            let state = params.get("state")?.as_str()?;
            let bytes = params
                .get("receivedBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            match state {
                "completed" => Some((guid, DownloadEvent::Done(bytes))),
                "canceled" => Some((guid, DownloadEvent::Canceled)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// One download step [`download_event`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    /// Started; Chrome's suggested file name.
    Began(Option<String>),
    /// Finished, with the byte count.
    Done(u64),
    Canceled,
}

/// `<session dir>/browser/tab`: the tab this agent's session last opened.
fn tab_file(session_dir: &Path) -> PathBuf {
    session_dir.join("browser").join("tab")
}

/// The page target an `open` without a page lands on: the tab this agent's session opened in an
/// earlier run when the browser still has it, else a new one (remembered for the next run). Was
/// a new tab per run: every `send_message` to a browser sub-agent left one more tab behind
/// (owner, 2026-11-15).
async fn reuse_or_create_tab(state: &mut State, session_dir: &Path) -> Result<String, String> {
    let file = tab_file(session_dir);
    // silent-ok: no file = this session never opened a tab
    let kept = std::fs::read_to_string(&file)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let cdp = state.cdp().await?;
    if let Some(kept) = kept {
        let result = cdp
            .call("Target.getTargets", json!({}), None, CALL_TIMEOUT)
            .await?;
        let alive = result
            .get("targetInfos")
            .and_then(Value::as_array)
            .is_some_and(|infos| {
                infos.iter().any(|t| {
                    t.get("type").and_then(Value::as_str) == Some("page")
                        && t.get("targetId").and_then(Value::as_str) == Some(kept.as_str())
                })
            });
        super::log(
            crate::log::Level::Info,
            "browser: kept tab",
            json!({"op": "browser.tab.reuse", "target": kept, "alive": alive}),
        );
        if alive {
            return Ok(kept);
        }
    }
    let result = cdp
        .call(
            "Target.createTarget",
            json!({"url": "about:blank"}),
            None,
            CALL_TIMEOUT,
        )
        .await?;
    let target_id = result
        .get("targetId")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Target.createTarget returned no targetId: {result}"))?
        .to_string();
    if let Err(error) = std::fs::create_dir_all(file.parent().unwrap_or(session_dir))
        .and_then(|()| std::fs::write(&file, &target_id))
    {
        super::log(
            crate::log::Level::Warn,
            "browser: tab not remembered",
            json!({"op": "browser.tab.keep", "file": file.display().to_string(), "error": error.to_string(), "next": "the next run opens a new tab"}),
        );
    }
    Ok(target_id)
}

async fn run_action(state: &mut State, args: BrowserArgs, ctx: &ToolCtx) -> Result<String, String> {
    let allowed = allowed_domains();
    match args.action.as_str() {
        "pages" => {
            let cdp = state.cdp().await?;
            let result = cdp
                .call("Target.getTargets", json!({}), None, CALL_TIMEOUT)
                .await?;
            let mut lines = Vec::new();
            if let Some(infos) = result.get("targetInfos").and_then(Value::as_array) {
                for t in infos {
                    if t.get("type").and_then(Value::as_str) == Some("page") {
                        lines.push(format!(
                            "{}  {}  {}",
                            t.get("targetId").and_then(Value::as_str).unwrap_or("?"),
                            t.get("url").and_then(Value::as_str).unwrap_or(""),
                            t.get("title").and_then(Value::as_str).unwrap_or("")
                        ));
                    }
                }
            }
            if lines.is_empty() {
                Ok("No open page targets.".to_string())
            } else {
                Ok(format!("targetId  url  title\n{}", lines.join("\n")))
            }
        }
        "open" | "navigate" => {
            // silent-ok: parse_browser required url for open/navigate
            let url = args.url.clone().unwrap_or_default();
            check_url(&url, &allowed)?;
            if let Some(target_id) = args.target_id.clone() {
                state.switch_to(target_id).await?;
            } else if state.page.is_none() {
                let target_id = reuse_or_create_tab(state, &ctx.session_dir).await?;
                state.switch_to(target_id).await?;
            }
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            cdp.call(
                "Page.navigate",
                json!({"url": url}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            let loaded = state.wait_event("Page.loadEventFired", &session).await;
            // silent-ok: parse_browser required url
            Ok(format!("Navigated to {}.", args.url.unwrap_or_default())
                + &if loaded {
                    String::new()
                } else {
                    " (load event not seen in 10s - snapshot anyway)".to_string()
                })
        }
        "snapshot" => {
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            let result = cdp
                .call(
                    "Accessibility.getFullAXTree",
                    json!({}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            let nodes = result
                .get("nodes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(); // silent-ok: no nodes = the empty-tree reply below
            let (lines, map) = snapshot_lines(&nodes);
            state.uid_map = map;
            if lines.is_empty() {
                return Ok("The page's accessibility tree is empty.".to_string());
            }
            let (kept, more) = if lines.len() > SNAPSHOT_MAX_LINES {
                (
                    SNAPSHOT_MAX_LINES,
                    format!("\n... {} more lines", lines.len() - SNAPSHOT_MAX_LINES),
                )
            } else {
                (lines.len(), String::new())
            };
            Ok(format!(
                "{}{}",
                lines[..kept].join("\n"),
                more.trim_start_matches('\n')
            ))
        }
        "click" | "hover" => {
            let uid = uid_number(args.uid.as_deref()).unwrap_or(0);
            click_uid(state, uid, args.action == "hover").await
        }
        "download" => {
            let uid = uid_number(args.uid.as_deref()).unwrap_or(0);
            // silent-ok: parse_browser required dir for download
            let dir = download_dir(&ctx.cwd, &args.dir.clone().unwrap_or_default())?;
            let ms = args
                .timeout_ms
                .unwrap_or(DEFAULT_DOWNLOAD_MS)
                .min(MAX_DOWNLOAD_MS);
            let cdp = state.cdp().await?;
            cdp.downloads.clear();
            cdp.call(
                "Browser.setDownloadBehavior",
                // allowAndName: saved as <dir>/<guid>, renamed below, so nothing is overwritten.
                json!({"behavior": "allowAndName", "downloadPath": dir.to_string_lossy(), "eventsEnabled": true}),
                None,
                CALL_TIMEOUT,
            )
            .await?;
            let result = match click_uid(state, uid, false).await {
                Ok(_) => state.wait_download(Duration::from_millis(ms)).await,
                Err(e) => Err(e),
            };
            // Hand Chrome its own download folder back, whatever happened above.
            let reset = match state.cdp().await {
                Ok(cdp) => cdp
                    .call(
                        "Browser.setDownloadBehavior",
                        json!({"behavior": "default"}),
                        None,
                        CALL_TIMEOUT,
                    )
                    .await
                    .err(),
                Err(e) => Some(e),
            };
            let (guid, name, bytes) = result?;
            let saved = dir.join(&guid);
            let path = free_name(&dir, &safe_file_name(name.as_deref()));
            std::fs::rename(&saved, &path).map_err(|e| {
                format!(
                    "downloaded to {} but cannot rename it: {e}",
                    saved.display()
                )
            })?;
            let mut out = format!("Downloaded {} ({bytes} bytes).", path.display());
            if let Some(e) = reset {
                out.push_str(&format!(
                    " Warning: Chrome's download folder was not reset: {e}"
                ));
            }
            Ok(out)
        }
        "type" => {
            let uid = uid_number(args.uid.as_deref()).unwrap_or(0);
            // silent-ok: parse_browser required text for type
            let text = args.text.clone().unwrap_or_default();
            let session = state.session().await?;
            let object_id = state.resolve_uid(uid).await?;
            let cdp = state.cdp().await?;
            cdp.call(
                "Runtime.callFunctionOn",
                json!({"objectId": object_id, "functionDeclaration": FOCUS_CLEAR_JS, "returnByValue": true}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            cdp.call(
                "Input.insertText",
                json!({"text": text}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            Ok(format!(
                "Typed into uid={uid} (the old value was replaced)."
            ))
        }
        "select_option" => {
            let uid = uid_number(args.uid.as_deref()).unwrap_or(0);
            // silent-ok: parse_browser required text for select_option
            let want = args.text.clone().unwrap_or_default();
            let session = state.session().await?;
            let object_id = state.resolve_uid(uid).await?;
            let cdp = state.cdp().await?;
            let result = cdp
                .call(
                    "Runtime.callFunctionOn",
                    json!({"objectId": object_id, "functionDeclaration": SELECT_JS, "arguments": [{"value": want}], "returnByValue": true}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            let value = result
                .pointer("/result/value")
                .cloned()
                .unwrap_or(Value::Null);
            if value.get("ok").and_then(Value::as_bool) == Some(true) {
                let chosen = value
                    .get("chosen")
                    .and_then(Value::as_str)
                    .unwrap_or_default(); // silent-ok: decorates the reply only
                return Ok(format!("Selected \"{chosen}\" on uid={uid}."));
            }
            Err(format!(
                "Cannot select \"{want}\" on uid={uid}: {} (options: {})",
                value
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown reason"),
                value.get("options").cloned().unwrap_or(Value::Null)
            ))
        }
        "press" => {
            // silent-ok: parse_browser required key for press
            let spec = args.key.clone().unwrap_or_default();
            let (mods, key) = key_spec(&spec);
            let code = key_code(&key).ok_or_else(|| {
                format!(
                    "Unknown key '{spec}' - known: Enter, Tab, Escape, Backspace, Delete, Home, End, PageUp, PageDown, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, or one letter/digit, optionally Ctrl+/Alt+/Shift+/Meta+"
                )
            })?;
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            let mut down = json!({"type": "keyDown", "key": key, "code": key, "windowsVirtualKeyCode": code, "nativeVirtualKeyCode": code});
            if mods != 0 {
                down["modifiers"] = json!(mods);
            }
            // A held Ctrl/Alt/Meta is a shortcut, not text: only a plain printable key types.
            if mods & (MOD_CTRL | MOD_ALT | MOD_META) == 0 && key.chars().count() == 1 {
                down["text"] = json!(key);
            }
            let mut up = down.clone();
            up["type"] = json!("keyUp");
            if let Some(map) = up.as_object_mut() {
                map.remove("text");
            }
            for params in [down, up] {
                cdp.call(
                    "Input.dispatchKeyEvent",
                    params,
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            }
            Ok(format!("Pressed {spec}."))
        }
        "eval" => {
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            let result = cdp
                .call(
                    "Runtime.evaluate",
                    json!({"expression": args.expression.clone().unwrap_or_default(), "returnByValue": true}), // silent-ok: parse_browser required expression
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            if let Some(exception) = result.pointer("/exceptionDetails/exception") {
                return Ok(super::terminal::error_message(format!(
                    "JS error: {}",
                    exception
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                )));
            }
            Ok(result
                .pointer("/result/value")
                .cloned()
                .unwrap_or(Value::Null)
                .to_string())
        }
        "wait_for" => {
            let session = state.session().await?;
            let ms = args.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
            let js = wait_for_js(args.selector.as_deref(), args.text.as_deref(), ms);
            let cdp = state.cdp().await?;
            let result = cdp
                .call(
                    "Runtime.evaluate",
                    json!({"expression": js, "awaitPromise": true, "returnByValue": true}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            if let Some(exception) = result.pointer("/exceptionDetails/exception") {
                return Ok(super::terminal::error_message(format!(
                    "wait_for failed: {}",
                    exception
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                )));
            }
            let what = match (args.selector.as_deref(), args.text.as_deref()) {
                (Some(sel), _) => format!("selector \"{sel}\""),
                (None, Some(text)) => format!("text \"{text}\""),
                (None, None) => "nothing".to_string(), // silent-ok: parse_browser requires one
            };
            match result.pointer("/result/value").and_then(Value::as_str) {
                Some("selector") | Some("text") => Ok(format!("Found {what}.")),
                _ => Ok(format!("Timed out after {ms}ms: {what} not seen.")),
            }
        }
        "scroll" => {
            let dx = args.dx.unwrap_or(0);
            let dy = args.dy.unwrap_or(DEFAULT_SCROLL_DY);
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            let centre = cdp
                .call(
                    "Runtime.evaluate",
                    json!({"expression": "[window.innerWidth / 2, window.innerHeight / 2]", "returnByValue": true}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            let x = centre
                .pointer("/result/value/0")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let y = centre
                .pointer("/result/value/1")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
                Some(&session),
                CALL_TIMEOUT,
            )
            .await?;
            Ok(format!("Scrolled by ({dx}, {dy})."))
        }
        "click_at" => {
            let x = args.x.unwrap_or(0.0); // silent-ok: parse_browser required x
            let y = args.y.unwrap_or(0.0); // silent-ok: parse_browser required y
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            for kind in ["mousePressed", "mouseReleased"] {
                cdp.call(
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            }
            Ok(format!("Clicked at ({x:.0}, {y:.0})."))
        }
        "refresh" => {
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            cdp.call("Page.reload", json!({}), Some(&session), CALL_TIMEOUT)
                .await?;
            let loaded = state.wait_event("Page.loadEventFired", &session).await;
            Ok("Reloaded the page.".to_string()
                + &if loaded {
                    String::new()
                } else {
                    " (load event not seen in 10s - snapshot anyway)".to_string()
                })
        }
        "close" => {
            let target = match args.target_id.clone().or_else(|| state.target()) {
                Some(target) => target,
                None => return Err("No page open - nothing to close".to_string()),
            };
            let cdp = state.cdp().await?;
            cdp.call(
                "Target.closeTarget",
                json!({"targetId": target}),
                None,
                CALL_TIMEOUT,
            )
            .await?;
            if state.target().as_deref() == Some(target.as_str()) {
                state.page = None;
                state.uid_map.clear();
            }
            Ok(format!("Closed {target}."))
        }
        _ => {
            let session = state.session().await?;
            let cdp = state.cdp().await?;
            let result = cdp
                .call(
                    "Page.captureScreenshot",
                    json!({"format": "png"}),
                    Some(&session),
                    CALL_TIMEOUT,
                )
                .await?;
            let data = result
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Page.captureScreenshot returned no data: {result}"))?;
            let png = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| format!("Screenshot data is not base64: {e}"))?;
            state.shots += 1;
            let dir = ctx.session_dir.join("browser");
            let path = dir.join(format!("screenshot-{}.png", state.shots));
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&path, &png))
                .map_err(|e| format!("Cannot save the screenshot: {e}"))?;
            Ok(format!(
                "Saved {} ({} bytes). read_files that path to view it.",
                path.display(),
                png.len()
            ))
        }
    }
}

impl Tool for BrowserTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: "browser".into(),
            description: Some(
                "Drive a browser. Use the headless browser first when the turn starts on it (fast, no logins); call switch with engine chrome only when the site needs the owner's login, shows a bot check, or will not work headless, then open the url again. open/navigate only visit hosts in the allowlist. uids come from the last snapshot: snapshot again after a navigation. Every reply starts with page=<targetId> <url>. Clicks, hovers and typing are real input events at the element's centre; a JS alert/confirm is auto-accepted and reported. A screenshot lands in the session dir: read that file to view it. download clicks a link and saves the file into the folder you pass as dir (use the folder the owner named)."
                    .into(),
            ),
            parameters: browser_schema(),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> futures_util::future::BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let args = parse_browser(&input)?;
            browser_action(&self.state, args, ctx)
                .await
                .map_err(ToolError::Crash)
        })
    }
}

// ── browser_setup (agent `browser` only; owner gate C, 2026-10-29) ─────────────

/// The `[browser]` values this turn carries, as the shared check reads them.
pub fn setup_inputs() -> common::browser_status::Inputs {
    // silent-ok: an unset env is the blank config value (the bot always sends them)
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    common::browser_status::Inputs {
        transport: env(TRANSPORT_ENV),
        bsk_path: env(BSK_ENV),
        active_port: env(ACTIVE_PORT_ENV),
        launch: launch_enabled(),
        chrome_path: env(CHROME_ENV),
        allowed_domains: env(ALLOWED_DOMAINS_ENV),
        bsk_daemon: env(BSK_DAEMON_ENV) == "1",
        moli_path: env(MOLI_ENV),
        headless_first: headless_first(),
        own_chrome: own_chrome(),
    }
}

/// `1` = the bot supervises the bsk daemon (`[browser] bsk_daemon`; bot `harness::
/// BROWSER_BSK_DAEMON_ENV`).
pub const BSK_DAEMON_ENV: &str = "SAENGHARNESS_BROWSER_BSK_DAEMON";
/// The request file `browser_setup install` writes (bot `bsk_setup::REQUEST_ENV`): the bot reads
/// it after the turn and posts the owner's approval card. Unset = no bot (a direct run).
pub const INSTALL_REQUEST_ENV: &str = "SAENGHARNESS_BSK_INSTALL_REQUEST";

/// `browser_setup {action: "status"}`: the read-only setup check the owner's `!browser status`
/// also runs (`common::browser_status`), so the agent can say why a browser action fails.
/// `{action: "install", reason?}`: asks the owner to install the pinned bsk build (owner gate C,
/// 2026-10-30) — it only writes [`INSTALL_REQUEST_ENV`]; the owner's ✅ on the card installs.
pub struct BrowserSetupTool;

impl Tool for BrowserSetupTool {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: "browser_setup".into(),
            description: Some(
                "status: read-only check of the browser setup (bsk CLI + daemon + extension, the CDP port, launch, the domain allowlist, which transport the browser tool would use); call it when a browser action fails to connect. install: ask the owner to install or update the pinned bsk CLI; they get an approval card after this turn, nothing installs before they approve."
                    .into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["status", "install"]},
                    "reason": {"type": "string", "description": "install: one line for the owner"}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> futures_util::future::BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            if let Some(err) =
                unrecognized_keys("browser_setup", &self.def().parameters, &[], &input)
            {
                return Err(err);
            }
            let reason = match input.get("reason") {
                None => String::new(),
                Some(Value::String(s)) => s.trim().to_owned(),
                got => {
                    return Err(invalid(
                        "browser_setup",
                        &[("reason".into(), expected("string", got))],
                        None,
                    ));
                }
            };
            match input.get("action") {
                Some(Value::String(s)) if s == "status" => {}
                Some(Value::String(s)) if s == "install" => return Ok(request_install(&reason)),
                got => {
                    return Err(invalid(
                        "browser_setup",
                        &[("action".into(), expected("\"status\" | \"install\"", got))],
                        None,
                    ));
                }
            }
            let inputs = setup_inputs();
            tokio::task::spawn_blocking(move || common::browser_status::probe(&inputs).render())
                .await
                .map_err(|e| ToolError::Crash(format!("browser_setup: {e}")))
        })
    }
}

/// `browser_setup install`: writes the request file the bot turns into the owner's card.
fn request_install(reason: &str) -> String {
    let Some(path) = std::env::var_os(INSTALL_REQUEST_ENV).filter(|p| !p.is_empty()) else {
        return "No bot is attached to this run, so nobody can approve an install. Ask the owner to run `!browser install`.".to_string();
    };
    let body = json!({"reason": reason}).to_string();
    match std::fs::write(&path, body) {
        Ok(()) => {
            super::log(
                crate::log::Level::Info,
                "browser_setup: install requested",
                json!({"reason": reason}),
            );
            format!(
                "Install requested: after this turn the owner gets an approval card for bsk {} (pinned sha256). Nothing is installed until they approve; do not retry. Tell the owner you asked, then continue without bsk (CDP) or stop.",
                common::browser_status::PIN.version
            )
        }
        Err(e) => {
            super::log(
                crate::log::Level::Warn,
                "browser_setup: install request not written",
                json!({"error": e.to_string()}),
            );
            format!("Install request failed ({e}). Ask the owner to run `!browser install`.")
        }
    }
}
