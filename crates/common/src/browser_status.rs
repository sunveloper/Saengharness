//! Read-only browser setup check (`!browser status` in the bot, `browser_setup` in the harness;
//! owner gate C, 2026-10-29): what the `browser` tool would find right now. It starts, installs
//! and writes nothing: bsk runs with `BSK_AUTO_START=0` and only `--version` / `status --json`.
//! Also the pinned bsk build [`PIN`] the bot's approved install fetches (`bot::bsk_setup`).
//! Rules: docs/browser.md#setup-status, docs/browser.md#install.

use crate::process::{ConsoleMode, Program, plain_command};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The file Chrome rewrites with its CDP port + browser target path.
pub const ACTIVE_PORT_FILE: &str = "DevToolsActivePort";
/// How long one bsk call may take before the check gives up on it.
const BSK_TIMEOUT: Duration = Duration::from_secs(10);
/// TCP probe of the DevTools port.
const PORT_TIMEOUT: Duration = Duration::from_secs(1);

/// What a [`Pin`] installs: the exe inside its zip, where it goes, how its version is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// The BrowserSkill CLI (`bsk.exe`).
    Bsk,
    /// The Moli headless browser (`moli.exe`, docs/browser.md#moli).
    Moli,
}

impl Tool {
    /// The word cards and replies use (`bsk`, `moli`).
    pub fn label(self) -> &'static str {
        match self {
            Tool::Bsk => "bsk",
            Tool::Moli => "moli",
        }
    }

    /// The card title name.
    pub fn title(self) -> &'static str {
        match self {
            Tool::Bsk => "bsk (BrowserSkill CLI)",
            Tool::Moli => "Moli (headless browser)",
        }
    }

    /// The exe file name inside the release zip (either OS spelling is accepted there).
    pub fn exe_names(self) -> [&'static str; 2] {
        match self {
            Tool::Bsk => ["bsk.exe", "bsk"],
            Tool::Moli => ["moli.exe", "moli"],
        }
    }

    /// Where an install writes this tool for `inputs` ([`bsk_target`] / [`moli_target`]).
    pub fn target(self, inputs: &Inputs) -> Option<PathBuf> {
        match self {
            Tool::Bsk => bsk_target(&inputs.bsk_path),
            Tool::Moli => moli_target(&inputs.moli_path),
        }
    }

    /// `exe --version`'s first line (`bsk 0.4.0`, `moli 1.1.24`). Blocking.
    pub fn version(self, exe: &Path) -> Option<String> {
        match self {
            Tool::Bsk => bsk_version(exe),
            Tool::Moli => moli_version(exe),
        }
    }
}

/// One pinned release asset: the zip URL, its sha256 and the version its exe must report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub tool: Tool,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

/// The bsk build `!browser install` / `browser_setup install` installs (owner gate C,
/// 2026-10-30). Upgrading = a commit changing these three values (from the release's
/// `version.json`). Windows x64 only: [`pin_for_this_os`].
pub const PIN: Pin = Pin {
    tool: Tool::Bsk,
    version: "0.4.0",
    url: "https://github.com/Tencent/BrowserSkill/releases/download/cli-v0.4.0/bsk-v0.4.0-x86_64-pc-windows-msvc.zip",
    sha256: "6feeb22e608e63e3049b2611cf48fce73daac2420945c35174c16e784cdb2677",
};

/// Where to install bsk by hand when [`PIN`] does not fit this OS.
pub const INSTALL_GUIDE: &str =
    "https://github.com/Tencent/BrowserSkill/blob/main/AGENT_INSTALL.md";

/// [`PIN`] on Windows x64; `Err` = the one-line reason elsewhere (install by hand).
pub fn pin_for_this_os() -> Result<&'static Pin, String> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Ok(&PIN)
    } else {
        Err(format!(
            "the pinned bsk build is Windows x64 only; install bsk by hand: {INSTALL_GUIDE}"
        ))
    }
}

/// The Moli build `!browser install moli` installs (owner gate B, 2026-11-14; spike in
/// docs/spikes.md `Moli over CDP`). Upgrading = a commit changing the three values; the sha256
/// is the release asset's GitHub `digest`. Windows x64 only: [`moli_pin_for_this_os`].
pub const MOLI_PIN: Pin = Pin {
    tool: Tool::Moli,
    version: "1.1.24",
    url: "https://github.com/lexmount/moli/releases/download/v1.1.24/moli-x86_64-pc-windows-msvc.zip",
    sha256: "e57f7605aa8ef9d4b268d9bd232d3f285e6f1f81ccbcd4f0e6cda6ea94b4f3b0",
};

/// [`MOLI_PIN`] on Windows x64; `Err` = the one-line reason elsewhere (install by hand).
pub fn moli_pin_for_this_os() -> Result<&'static Pin, String> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Ok(&MOLI_PIN)
    } else {
        Err("the pinned Moli build is Windows x64 only; install it by hand: https://github.com/lexmount/moli#direct-installation".to_owned())
    }
}

/// The Moli executable: `configured`, else `moli` on PATH, else where the official installer
/// puts it ([`moli_default_path`]).
pub fn find_moli(configured: &str) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        return Some(PathBuf::from(configured.trim()));
    }
    let name = if cfg!(windows) { "moli.exe" } else { "moli" };
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
    {
        return Some(found);
    }
    moli_default_path().filter(|p| p.is_file())
}

/// The official installer's target, also `!browser install moli`'s: Windows
/// `%LOCALAPPDATA%/Moli/bin/moli.exe`, else `<home>/.local/bin/moli`.
pub fn moli_default_path() -> Option<PathBuf> {
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")?;
        Some(
            PathBuf::from(local)
                .join("Moli")
                .join("bin")
                .join("moli.exe"),
        )
    } else {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(".local").join("bin").join("moli"))
    }
}

/// Where an install writes Moli: the found executable (replaced), else [`moli_default_path`].
pub fn moli_target(configured: &str) -> Option<PathBuf> {
    find_moli(configured).or_else(moli_default_path)
}

/// `moli --version`'s first line (`moli 1.1.24`); `None` = the call failed. Blocking.
pub fn moli_version(exe: &Path) -> Option<String> {
    run_tool(&Program::Moli(exe.to_path_buf()), exe, &["--version"])
        .ok()
        .and_then(|out| out.lines().next().map(|l| l.trim().to_owned()))
        .filter(|l| !l.is_empty())
}

/// Where an install writes bsk: the found executable (it gets replaced), else the installer's
/// default `<home>/.local/bin/bsk[.exe]`. `None` = no home dir.
pub fn bsk_target(configured: &str) -> Option<PathBuf> {
    if let Some(found) = find_bsk(configured) {
        return Some(found);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let name = if cfg!(windows) { "bsk.exe" } else { "bsk" };
    Some(PathBuf::from(home).join(".local").join("bin").join(name))
}

/// The semver in a `bsk --version` line (`bsk 0.4.0` -> `0.4.0`).
pub fn version_number(line: &str) -> &str {
    line.split_whitespace().last().unwrap_or("")
}

/// What the check reads: `[browser]` config values (the bot) or the turn env (the harness).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inputs {
    /// `auto` / `bsk` / `cdp`; blank = `auto`.
    pub transport: String,
    pub bsk_path: String,
    /// `DevToolsActivePort` path; blank = Chrome's default user-data dir.
    pub active_port: String,
    pub launch: bool,
    pub chrome_path: String,
    /// csv.
    pub allowed_domains: String,
    /// `[browser] bsk_daemon`: the bot keeps `bsk daemon start --foreground` running.
    pub bsk_daemon: bool,
    /// `[browser] moli_path`; blank = [`find_moli`] discovery.
    pub moli_path: String,
    /// `[browser] headless_first`: an `auto` turn starts on Moli.
    pub headless_first: bool,
    /// `[browser] own_chrome`: the CDP side runs the bot's own Chrome only.
    pub own_chrome: bool,
}

/// `ws://` URL of the browser target from a `DevToolsActivePort` file's text: line 1 = port,
/// line 2 = absolute path (`/devtools/browser/<id>`); blank lines and CRLF are skipped. Same
/// reading as chrome-devtools-mcp `browser.js` autoConnect.
pub fn active_port_ws_url(text: &str) -> Result<String, String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let (Some(port), Some(path)) = (lines.next(), lines.next()) else {
        return Err(format!("Invalid DevToolsActivePort '{}'", text.trim()));
    };
    match port.parse::<u16>() {
        Ok(p) if p > 0 => {}
        _ => return Err(format!("Invalid port '{port}' in DevToolsActivePort")),
    }
    if !path.starts_with('/') {
        return Err(format!("Invalid path '{path}' in DevToolsActivePort"));
    }
    Ok(format!("ws://127.0.0.1:{port}{path}"))
}

/// The TCP number in an [`active_port_ws_url`] (`ws://127.0.0.1:<port><path>`).
pub fn port_of(url: &str) -> Option<u16> {
    url.strip_prefix("ws://")
        .and_then(|rest| rest.split('/').next())
        .and_then(|host| host.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
}

/// `bsk status --json` -> is a browser (the extension) connected to the daemon?
pub fn browsers_connected(json: &str) -> bool {
    browser_count(json).is_some_and(|n| n > 0)
}

/// The `browsers` array length of a `bsk status --json` reply; `None` = not that shape.
pub fn browser_count(json: &str) -> Option<usize> {
    serde_json::from_str::<Value>(json)
        .ok()? // silent-ok: a non-JSON reply is "not that shape", which None already says
        .get("browsers")?
        .as_array()
        .map(Vec::len)
}

/// The bsk executable: `configured`, else `bsk` on PATH, else the installer's default
/// (`<home>/.local/bin/bsk[.exe]`).
pub fn find_bsk(configured: &str) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        return Some(PathBuf::from(configured.trim()));
    }
    let names: [&str; 2] = if cfg!(windows) {
        ["bsk.exe", "bsk"]
    } else {
        ["bsk", "bsk.exe"]
    };
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&path)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|p| p.is_file())
    {
        return Some(found);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    home.map(|home| {
        PathBuf::from(home)
            .join(".local")
            .join("bin")
            .join(names[0])
    })
    .filter(|p| p.is_file())
}

/// The Chrome to start: `configured`, else the first platform default that exists.
pub fn find_chrome(configured: &str) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        return Some(PathBuf::from(configured.trim()));
    }
    #[cfg(windows)]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Ok(base) = std::env::var(root) else {
                continue;
            };
            candidates.push(
                PathBuf::from(base)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe"),
            );
        }
        candidates.into_iter().find(|p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        let names = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ];
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|p| p.is_file())
    }
}

/// The `DevToolsActivePort` path: `configured`, else Chrome's default user-data dir
/// (`%LOCALAPPDATA%\Google\Chrome\User Data`).
pub fn active_port_path(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.trim().to_owned();
    }
    // silent-ok: blank LOCALAPPDATA just makes the default path unreadable, which the read error names
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    format!("{local}\\Google\\Chrome\\User Data\\{ACTIVE_PORT_FILE}")
}

/// The bsk side of the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bsk {
    /// No executable found (or the configured path is not a file).
    Missing { configured: String },
    Found {
        path: PathBuf,
        /// `bsk --version` first line; `None` = the call failed.
        version: Option<String>,
        /// Connected browsers, or why `status --json` failed (the daemon is down, ...).
        daemon: Result<usize, String>,
    },
}

/// The CDP side: the port file and whether anything listens on its port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cdp {
    Missing,
    Invalid(String),
    Closed(u16),
    Open(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub transport: String,
    pub bsk: Bsk,
    /// The bot supervises the bsk daemon (`[browser] bsk_daemon`).
    pub bsk_daemon: bool,
    pub port_file: String,
    pub cdp: Cdp,
    pub launch: bool,
    pub chrome: Option<PathBuf>,
    pub allowed: Vec<String>,
    /// Moli (`--lite`, `transport = "moli"`): the found exe and its `--version`; `None` = none.
    pub moli: Option<(PathBuf, Option<String>)>,
    /// `[browser] headless_first` (with `auto`: Moli first, Chrome through `switch`).
    pub headless_first: bool,
    /// `[browser] own_chrome`: CDP = the bot's own Chrome, never the owner's port.
    pub own_chrome: bool,
}

/// Runs `exe args` with `BSK_AUTO_START=0`, no console, a [`BSK_TIMEOUT`] cap; `Ok(stdout)` on
/// exit 0, else the reply's `message` (bsk prints JSON errors) or its first stderr line.
fn run_bsk(exe: &Path, args: &[&str]) -> Result<String, String> {
    run_tool(&Program::Bsk(exe.to_path_buf()), exe, args)
}

/// [`run_bsk`] for any found exe (`BSK_AUTO_START` is inert for others).
fn run_tool(program: &Program, exe: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = plain_command(program, ConsoleMode::NoWindow)
        .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    cmd.args(args)
        .env("BSK_AUTO_START", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    let started = Instant::now();
    // ponytail: polls try_wait; bsk's replies are a few hundred bytes, under any pipe buffer.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < BSK_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill(); // silent-ok: reporting the timeout is the outcome
                return Err(format!(
                    "bsk {} timed out after {}s",
                    args.join(" "),
                    BSK_TIMEOUT.as_secs()
                ));
            }
            Err(e) => return Err(format!("bsk {}: {e}", args.join(" "))),
        }
    };
    let (mut out, mut err) = (String::new(), String::new());
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut out); // silent-ok: an unreadable pipe reads as empty output
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut err); // silent-ok: same as stdout
    }
    if status.success() {
        return Ok(out);
    }
    let from_json = serde_json::from_str::<Value>(&out)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned));
    Err(from_json
        .or_else(|| {
            err.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("bsk {} failed ({status})", args.join(" "))))
}

/// `exe --version`'s first line (`bsk 0.4.0`); `None` = the call failed or printed nothing.
pub fn bsk_version(exe: &Path) -> Option<String> {
    run_bsk(exe, &["--version"])
        .ok()
        .and_then(|out| out.lines().next().map(|l| l.trim().to_owned()))
        .filter(|l| !l.is_empty())
}

/// The bsk side for `configured` (blank = discovery).
pub fn probe_bsk(configured: &str) -> Bsk {
    let Some(path) = find_bsk(configured).filter(|p| p.is_file()) else {
        return Bsk::Missing {
            configured: configured.trim().to_owned(),
        };
    };
    let version = bsk_version(&path);
    let daemon = run_bsk(&path, &["status", "--json"]).and_then(|out| {
        browser_count(&out).ok_or_else(|| "status --json: unexpected reply".to_owned())
    });
    Bsk::Found {
        path,
        version,
        daemon,
    }
}

/// The CDP side for the port file at `path`.
pub fn probe_cdp(path: &str) -> Cdp {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Cdp::Missing;
    };
    let port = match active_port_ws_url(&text).map(|url| port_of(&url)) {
        Ok(Some(port)) => port,
        Ok(None) => return Cdp::Invalid("no port".to_owned()),
        Err(e) => return Cdp::Invalid(e),
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&addr, PORT_TIMEOUT).is_ok() {
        Cdp::Open(port)
    } else {
        Cdp::Closed(port)
    }
}

/// The whole check. Blocking (bsk calls up to [`BSK_TIMEOUT`] each): run it off async threads.
pub fn probe(inputs: &Inputs) -> Status {
    let port_file = active_port_path(&inputs.active_port);
    Status {
        transport: match inputs.transport.trim().to_ascii_lowercase().as_str() {
            "" => "auto".to_owned(),
            t => t.to_owned(),
        },
        bsk: probe_bsk(&inputs.bsk_path),
        bsk_daemon: inputs.bsk_daemon,
        cdp: probe_cdp(&port_file),
        port_file,
        launch: inputs.launch,
        chrome: find_chrome(&inputs.chrome_path).filter(|p| p.is_file()),
        allowed: inputs
            .allowed_domains
            .split(',')
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| d.trim_start_matches('.').to_ascii_lowercase())
            .collect(),
        moli: find_moli(&inputs.moli_path)
            .filter(|p| p.is_file())
            .map(|p| {
                let version = moli_version(&p);
                (p, version)
            }),
        headless_first: inputs.headless_first,
        own_chrome: inputs.own_chrome,
    }
}

impl Status {
    fn bsk_ready(&self) -> bool {
        matches!(&self.bsk, Bsk::Found { daemon: Ok(n), .. } if *n > 0)
    }

    fn cdp_ready(&self) -> bool {
        if self.own_chrome {
            return self.chrome.is_some();
        }
        matches!(self.cdp, Cdp::Open(_)) || (self.launch && self.chrome.is_some())
    }

    /// What the next `browser` action would use: `bsk`, `cdp`, or `none` (it would fail).
    pub fn effective(&self) -> &'static str {
        match self.transport.as_str() {
            "bsk" if self.bsk_ready() => "bsk",
            "bsk" => "none",
            "cdp" if self.cdp_ready() => "cdp",
            "cdp" => "none",
            // Opt-in and self-checking: it falls back to the normal order when it cannot start.
            "lightpanda" => "lightpanda",
            "moli" => "moli",
            "auto" if self.headless_first && self.moli.is_some() => "moli",
            _ if self.bsk_ready() => "bsk",
            _ if self.cdp_ready() => "cdp",
            _ => "none",
        }
    }

    /// Plain-text report, one fact per line, then `Fix:` lines for what blocks a browser turn.
    /// English: the AI reads it as a tool result, the owner as a status reply.
    pub fn render(&self) -> String {
        let mut lines = vec![format!(
            "Transport: {} (configured {})",
            self.effective(),
            self.transport
        )];
        let mut fixes: Vec<String> = Vec::new();
        match &self.bsk {
            Bsk::Missing { configured } if configured.is_empty() => {
                lines.push("bsk: not found (PATH, ~/.local/bin)".to_owned());
                if self.transport != "cdp" {
                    fixes.push(format!("install bsk {}: `!browser install` (owner) or browser_setup install (asks the owner)", PIN.version));
                }
            }
            Bsk::Missing { configured } => {
                lines.push(format!("bsk: not found at {configured}"));
                fixes.push(
                    "fix [browser] bsk_path, or blank it to search PATH and ~/.local/bin"
                        .to_owned(),
                );
            }
            Bsk::Found {
                path,
                version,
                daemon,
            } => {
                let shown = version.as_deref().unwrap_or("version unknown");
                lines.push(format!("bsk: {shown} at {}", path.display()));
                if version
                    .as_deref()
                    .is_some_and(|v| version_number(v) != PIN.version)
                {
                    fixes.push(format!(
                        "update bsk to {}: `!browser install` (owner) or browser_setup install (asks the owner)",
                        PIN.version
                    ));
                }
                match daemon {
                    Ok(0) => {
                        lines.push("bsk daemon: up, no browser connected".to_owned());
                        fixes
                            .push("open Chrome with the BrowserSkill extension enabled".to_owned());
                    }
                    Ok(n) => lines.push(format!("bsk daemon: up, {n} browser(s) connected")),
                    Err(e) => {
                        let supervised = if self.bsk_daemon {
                            ", the bot restarts it"
                        } else {
                            ""
                        };
                        lines.push(format!(
                            "bsk daemon: down ({}){supervised}",
                            first_sentence(e)
                        ));
                        if !self.bsk_daemon {
                            fixes.push("start the daemon: set [browser] bsk_daemon = true (the bot keeps it running), or `bsk daemon start --foreground` in a terminal that stays open".to_owned());
                        }
                    }
                }
            }
        }
        lines.push(match &self.cdp {
            Cdp::Missing => format!("CDP: no {ACTIVE_PORT_FILE} at {}", self.port_file),
            Cdp::Invalid(e) => format!("CDP: {} unreadable ({e})", self.port_file),
            Cdp::Closed(port) => {
                format!("CDP: port {port} closed (Chrome closed, or remote debugging off)")
            }
            Cdp::Open(port) => format!("CDP: port {port} listening"),
        });
        if self.own_chrome {
            lines.push("Own Chrome: on (the bot's profile, no Allow dialog)".to_owned());
        }
        lines.push(match (&self.chrome, self.launch) {
            (Some(path), true) => format!("Launch: on, Chrome at {}", path.display()),
            (Some(path), false) => format!("Launch: off (Chrome at {})", path.display()),
            (None, on) => format!("Launch: {}, no Chrome found", if on { "on" } else { "off" }),
        });
        let moli_fix = format!(
            "`!browser install moli` (owner) for Moli {}",
            MOLI_PIN.version
        );
        match &self.moli {
            Some((path, version)) => {
                let shown = version.as_deref().unwrap_or("version unknown");
                let role = if self.headless_first && self.transport == "auto" {
                    "first; switch to chrome when needed"
                } else {
                    "--lite"
                };
                lines.push(format!("Moli: {shown} at {} ({role})", path.display()));
                if version
                    .as_deref()
                    .is_some_and(|v| version_number(v) != MOLI_PIN.version)
                {
                    fixes.push(format!("update Moli: {moli_fix}"));
                }
            }
            None => {
                lines
                    .push("Moli: not installed (--lite falls back to the normal order)".to_owned());
                if self.transport == "moli" || (self.headless_first && self.transport == "auto") {
                    fixes.push(format!("install Moli: {moli_fix}"));
                }
            }
        }
        if self.allowed.is_empty() {
            lines.push("Allowed domains: none (every open/navigate is refused)".to_owned());
            fixes.push("set [browser] allowed_domains (csv)".to_owned());
        } else if self.allowed.iter().any(|d| d == "*") {
            lines.push("Allowed domains: * (every host)".to_owned());
        } else {
            lines.push(format!("Allowed domains: {}", self.allowed.join(", ")));
        }
        if self.effective() == "none" && self.own_chrome && self.chrome.is_none() {
            fixes.push("set [browser] chrome_path".to_owned());
        } else if self.effective() == "none" {
            if !matches!(self.cdp, Cdp::Open(_)) {
                fixes.push(
                    "or for CDP: turn on chrome://inspect/#remote-debugging, or set [browser] launch = true".to_owned(),
                );
            }
            if self.transport == "cdp" && self.launch && self.chrome.is_none() {
                fixes.push("set [browser] chrome_path".to_owned());
            }
        }
        lines.extend(fixes.into_iter().map(|f| format!("Fix: {f}")));
        lines.join("\n")
    }
}

/// bsk's error messages run long: keep up to the first `;` or `.`.
fn first_sentence(text: &str) -> &str {
    let end = text.find([';', '\n']).unwrap_or(text.len());
    text[..end].trim().trim_end_matches('.')
}
