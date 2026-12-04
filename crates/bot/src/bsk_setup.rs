//! bsk / Moli install + bsk daemon (PLAN.md 4b, owner gate C 2026-10-30; Moli owner gate B
//! 2026-11-14; docs/browser.md#install). One flow for both: [`Pin::tool`] picks the exe.
//!
//! - Install: [`common::browser_status::PIN`] only (version + URL + sha256 pinned in code). The
//!   asset is downloaded to a temp file, its sha256 checked (a mismatch writes nothing), `bsk.exe`
//!   pulled from the zip, the old exe renamed to `bsk.exe.old`, the new one moved in, then
//!   `--version` must print the pinned version (else the old exe comes back).
//! - Approval: nothing installs without the owner's ✅ on the card ([`card`]); `!browser install`
//!   posts it, and so does a harness turn whose `browser_setup install` left a request file in the
//!   session dir ([`REQUEST_FILE`], read after the turn by `Backends::take_bsk_request`).
//! - Daemon: `[browser] bsk_daemon = true` keeps `bsk daemon start --foreground` as a bot child
//!   ([`supervise`]); it restarts with a backoff, and the install restarts it on the new exe.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::browser_status::{self, Pin, Tool};
use sha2::{Digest, Sha256};
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::{Component, EmojiReactionType};

use crate::cards::PREFIX;
use crate::out::Message;

/// Router kind: `saengharness:bsk:{ok|no}`.
pub const KIND: &str = "bsk";
/// The file `browser_setup install` writes in the turn's session dir: the bot hands its path to
/// the turn as [`REQUEST_ENV`] (sub-agents inherit it), so a sub-agent's call lands there too.
pub const REQUEST_FILE: &str = "bsk-install-request.json";
/// Harness `tools::browser::INSTALL_REQUEST_ENV`; `tests/bsk_setup.rs` pins them equal.
pub const REQUEST_ENV: &str = "SAENGHARNESS_BSK_INSTALL_REQUEST";
/// Largest asset accepted (the 0.4.0 zip is ~8 MB).
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
/// Whole download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// Daemon restart backoff: first wait, cap.
const BACKOFF_START: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
/// A daemon that ran this long resets the backoff.
const HEALTHY_RUN: Duration = Duration::from_secs(60);
/// The daemon never idles out while the bot supervises it.
const DAEMON_IDLE: &str = "8760h";

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub path: PathBuf,
    /// `--version` of the new exe.
    pub version: String,
    /// The replaced exe's `--version`; `None` = nothing was there.
    pub previous: Option<String>,
}

/// sha256 of `bytes` as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The `tool`'s exe inside a release zip (`bsk.exe` / `moli.exe`, or the unix name), at any depth.
pub fn exe_from_zip(zip_bytes: &[u8], tool: Tool) -> Result<Vec<u8>, String> {
    let [win, unix] = tool.exe_names();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|e| format!("not a zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry {i}: {e}"))?;
        let full = entry
            .name()
            .map_err(|e| format!("zip entry {i} name: {e}"))?
            .into_owned();
        let name = full.rsplit(['/', '\\']).next().unwrap_or("");
        if name.eq_ignore_ascii_case(win) || name == unix {
            let mut out = Vec::new();
            entry
                .by_ref()
                .take(MAX_ASSET_BYTES * 4)
                .read_to_end(&mut out)
                .map_err(|e| format!("unzip {name}: {e}"))?;
            return Ok(out);
        }
    }
    Err(format!("the zip holds no {win}"))
}

/// Checks `asset` against `pin`, then swaps the exe at `target` (old one kept as `<name>.old`
/// until the new one answers `--version` with `pin.version`). `check` runs `--version`.
/// A sha mismatch or a zip without bsk writes nothing.
pub fn install_asset(
    asset: &[u8],
    pin: &Pin,
    target: &Path,
    check: &dyn Fn(&Path) -> Option<String>,
) -> Result<Installed, String> {
    let got = sha256_hex(asset);
    if !got.eq_ignore_ascii_case(pin.sha256) {
        return Err(format!(
            "sha256 mismatch: got {got}, pinned {} — nothing installed",
            pin.sha256
        ));
    }
    let label = pin.tool.label();
    let exe = exe_from_zip(asset, pin.tool)?;
    let dir = target
        .parent()
        .ok_or(format!("{} has no parent dir", target.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let name = target
        .file_name()
        .unwrap_or(std::ffi::OsStr::new(pin.tool.exe_names()[0]))
        .to_string_lossy()
        .into_owned();
    let staged = dir.join(format!("{name}.new"));
    let old = dir.join(format!("{name}.old"));
    std::fs::write(&staged, &exe).map_err(|e| format!("write {}: {e}", staged.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)) {
            tracing::warn!(path = %staged.display(), error = %e, "bsk-setup: chmod failed");
        }
    }
    let previous = target.is_file().then(|| check(target)).flatten();
    let had_old = target.is_file();
    if had_old {
        if old.exists()
            && let Err(e) = std::fs::remove_file(&old)
        {
            tracing::warn!(path = %old.display(), error = %e, "bsk-setup: stale .old not removed");
        }
        // Windows lets a running exe be renamed, not overwritten.
        std::fs::rename(target, &old).map_err(|e| {
            discard(&staged);
            format!("move the old {label} aside ({}): {e}", target.display())
        })?;
    }
    if let Err(e) = std::fs::rename(&staged, target) {
        restore(had_old, &old, target);
        discard(&staged);
        return Err(format!(
            "place the new {label} at {}: {e}",
            target.display()
        ));
    }
    let version = check(target).unwrap_or_default(); // silent-ok: an empty version fails the check below, which says so
    if browser_status::version_number(&version) != pin.version {
        discard(target);
        restore(had_old, &old, target);
        return Err(format!(
            "the new {label} answered {:?} to --version, expected {} — the old one is back",
            version, pin.version
        ));
    }
    Ok(Installed {
        path: target.to_path_buf(),
        version,
        previous,
    })
}

fn discard(path: &Path) {
    if path.exists()
        && let Err(e) = std::fs::remove_file(path)
    {
        tracing::warn!(path = %path.display(), error = %e, "bsk-setup: file not removed");
    }
}

fn restore(had_old: bool, old: &Path, target: &Path) {
    if had_old && let Err(e) = std::fs::rename(old, target) {
        tracing::error!(from = %old.display(), to = %target.display(), error = %e, "bsk-setup: old bsk not restored");
    }
}

/// Downloads `pin.url` (capped at [`MAX_ASSET_BYTES`]).
pub async fn download(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = http
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("download {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download {url}: HTTP {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n > MAX_ASSET_BYTES) {
        return Err(format!(
            "download {url}: larger than {MAX_ASSET_BYTES} bytes"
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("download {url}: {e}"))?;
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(format!(
            "download {url}: larger than {MAX_ASSET_BYTES} bytes"
        ));
    }
    Ok(bytes.to_vec())
}

/// The owner's ✅ path: download `pin`, install it at `target`, check `--version`.
pub async fn install(
    http: &reqwest::Client,
    pin: &'static Pin,
    target: PathBuf,
) -> Result<Installed, String> {
    let asset = download(http, pin.url).await?;
    tracing::info!(
        bytes = asset.len(),
        url = pin.url,
        tool = pin.tool.label(),
        "bsk-setup: asset downloaded"
    );
    tokio::task::spawn_blocking(move || {
        install_asset(&asset, pin, &target, &|p| pin.tool.version(p))
    })
    .await
    .map_err(|e| format!("install task failed: {e}"))?
}

/// The approval card: what will be installed where, ✅ / ❌. `reason` = why it was asked.
pub fn card(pin: &Pin, target: &Path, current: Option<&str>, reason: &str) -> Message {
    let now = current.unwrap_or("not installed");
    let title = pin.tool.title();
    let mut lines = vec![
        crate::t!(th: format!("🧩 **ติดตั้ง {title}** — รออนุมัติ"), en: format!("🧩 **Install {title}** — needs approval")),
        format!("`{now}` → `{} {}`", pin.tool.label(), pin.version),
        format!("URL: <{}>", pin.url),
        format!("sha256: `{}`", pin.sha256),
        format!("→ `{}`", target.display()),
    ];
    if !reason.trim().is_empty() {
        lines.push(format!("> {}", reason.trim()));
    }
    lines.push(
        crate::t!(
            th: "✅ ดาวน์โหลด + ตรวจ sha256 + ติดตั้ง (ตัวเก่าเก็บเป็น `.old`) · ❌ ไม่ติดตั้ง",
            en: "✅ download + check sha256 + install (old exe kept as `.old`) · ❌ skip",
        )
        .to_owned(),
    );
    Message {
        content: lines.join("\n"),
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: [
                ("ok", "✅", "Install", ButtonStyle::Success),
                ("no", "❌", "Skip", ButtonStyle::Danger),
            ]
            .into_iter()
            .map(|(action, emoji, label, style)| {
                Component::Button(Button {
                    id: None,
                    custom_id: Some(button_id(pin.tool, action)),
                    disabled: false,
                    emoji: Some(EmojiReactionType::Unicode {
                        name: emoji.to_owned(),
                    }),
                    label: Some(label.to_owned()),
                    style,
                    url: None,
                    sku_id: None,
                })
            })
            .collect(),
        })],
        ..Message::default()
    }
}

/// A card button id: `saengharness:bsk:{ok|no}` for bsk (the ids cards carried before Moli),
/// `saengharness:bsk:{ok|no}:moli` for Moli.
fn button_id(tool: Tool, action: &str) -> String {
    match tool {
        Tool::Bsk => format!("{PREFIX}{KIND}:{action}"),
        Tool::Moli => format!("{PREFIX}{KIND}:{action}:moli"),
    }
}

/// `saengharness:bsk:ok[:moli]` -> `Some((true, tool))`, `:no[:moli]` -> `Some((false, tool))`,
/// else `None`.
pub fn click_action(custom_id: &str) -> Option<(bool, Tool)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (action, tool) = match rest.strip_suffix(":moli") {
        Some(action) => (action, Tool::Moli),
        None => (rest, Tool::Bsk),
    };
    match action {
        ":ok" => Some((true, tool)),
        ":no" => Some((false, tool)),
        _ => None,
    }
}

/// The card's ✅/❌ (router kind [`KIND`]): the buttons go away at once (one install per card),
/// ✅ posts `⏳`, installs (download + sha256 + swap) and posts the result line; ❌ says skipped.
/// No setup wired or an unknown action: ack only.
pub async fn click(
    setup: Option<Arc<Setup>>,
    queue: &crate::out::edit_queue::EditQueue,
    mut click: crate::router::Click,
) {
    let out = queue.out();
    let (Some(setup), Some((approve, tool))) = (setup, click_action(&click.custom_id)) else {
        tracing::warn!(custom_id = %click.custom_id, reason = "not wired or unknown action", "bsk-setup: click skipped");
        if let Err(error) = out.defer_update(&click.interaction).await {
            tracing::warn!(%error, "bsk-setup: click ack failed");
        }
        return;
    };
    let edit = crate::out::Edit {
        components: Some(Vec::new()),
        ..crate::out::Edit::default()
    };
    queue.respond_edit(&mut click.interaction, edit).await;
    tracing::info!(approve, tool = tool.label(), "bsk-setup: card answered");
    let Some(channel) = click
        .channel
        .or(click.interaction.message.map(|m| m.channel))
    else {
        return;
    };
    let say = |text: String| async move {
        let msg = Message {
            content: text,
            ..Message::default()
        };
        if let Err(error) = out.send(channel, &msg).await {
            tracing::warn!(%error, "bsk-setup: reply not sent");
        }
    };
    let label = tool.label();
    if !approve {
        say(crate::t!(th: format!("❌ ไม่ติดตั้ง {label}"), en: format!("❌ {label} install skipped")))
            .await;
        return;
    }
    say(crate::t!(th: "⏳ กำลังติดตั้ง…", en: "⏳ Installing…").to_owned()).await;
    say(setup.approve(tool).await).await;
}

/// The result line after a ✅ for `tool`.
pub fn outcome_text(tool: Tool, result: &Result<Installed, String>) -> String {
    let label = tool.label();
    match result {
        Ok(done) => {
            let from = done.previous.as_deref().unwrap_or("none");
            crate::t!(
                th: format!("✅ ติดตั้ง `{}` แล้วที่ `{}` (เดิม `{from}`)", done.version, done.path.display()),
                en: format!("✅ Installed `{}` at `{}` (was `{from}`)", done.version, done.path.display()),
            )
        }
        Err(e) => crate::t!(
            th: format!("❌ ติดตั้ง {label} ไม่สำเร็จ: {e}"),
            en: format!("❌ {label} install failed: {e}"),
        ),
    }
}

/// The request a `browser_setup install` call left in `session_dir` (the file is removed);
/// `Some(reason)` = post the card. Blocking.
pub fn take_request(session_dir: &Path) -> Option<String> {
    let path = session_dir.join(REQUEST_FILE);
    let text = std::fs::read_to_string(&path).ok()?; // silent-ok: no file = no request, the normal case
    if let Err(e) = std::fs::remove_file(&path) {
        tracing::warn!(path = %path.display(), error = %e, "bsk-setup: request file not removed");
    }
    let reason = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("reason").and_then(|r| r.as_str()).map(str::to_owned))
        .unwrap_or_default(); // silent-ok: a request without a reason still asks; the card says nothing extra
    Some(reason)
}

/// Owner side of the install: the card for `inputs`, the ✅ / ❌ handling, the daemon restart.
pub struct Setup {
    /// What gets installed: [`browser_status::pin_for_this_os`] in production; `Err` = the
    /// one-line reason no install applies here.
    pub pin: Result<&'static Pin, String>,
    /// The Moli build (`!browser install moli`): [`browser_status::moli_pin_for_this_os`].
    pub moli_pin: Result<&'static Pin, String>,
    pub inputs: browser_status::Inputs,
    pub http: reqwest::Client,
    /// Restarts the supervised daemon after an install; `None` = no supervisor.
    pub daemon: Option<Arc<Daemon>>,
}

/// The card for this machine (`bsk_path` = `[browser] bsk_path`), or `Err(text)` when no
/// install applies (other OS, no home). Blocking (`--version`).
pub fn machine_card(bsk_path: &str, reason: &str) -> Result<Message, String> {
    let inputs = browser_status::Inputs {
        bsk_path: bsk_path.to_owned(),
        ..Default::default()
    };
    pin_card(browser_status::pin_for_this_os()?, &inputs, reason)
}

fn pin_card(pin: &Pin, inputs: &browser_status::Inputs, reason: &str) -> Result<Message, String> {
    let target = pin
        .tool
        .target(inputs)
        .ok_or(format!("no home dir to install {} into", pin.tool.label()))?;
    let current = target
        .is_file()
        .then(|| pin.tool.version(&target))
        .flatten();
    Ok(card(pin, &target, current.as_deref(), reason))
}

impl Setup {
    /// This setup's pin for `tool`.
    fn pin_of(&self, tool: Tool) -> Result<&'static Pin, String> {
        match tool {
            Tool::Bsk => self.pin.clone(),
            Tool::Moli => self.moli_pin.clone(),
        }
    }

    /// Whether a `!browser` turn (`lite` = `--lite`) would start on Moli while no Moli is
    /// installed and a pin exists: then `!browser` installs it itself (owner 2026-11-15, "I only
    /// want to type !browser"; the sha256 pin is the safety gate, no card). Blocking (file stat).
    pub fn moli_missing(&self, lite: bool) -> bool {
        let inputs = &self.inputs;
        let wanted = lite
            || match inputs.transport.trim().to_ascii_lowercase().as_str() {
                "moli" => true,
                "" | "auto" => inputs.headless_first,
                _ => false,
            };
        wanted
            && self.moli_pin.is_ok()
            && browser_status::find_moli(&inputs.moli_path)
                .filter(|p| p.is_file())
                .is_none()
    }

    /// Boot (owner gate A 2026-11-18): installs the pinned Moli when a turn would start on it
    /// and none is there, so browser sub-agents the model starts get it too, not only
    /// `!browser`. `None` = nothing to do; else the result line of [`Setup::approve`].
    pub async fn install_moli_if_missing(&self) -> Option<String> {
        if !self.moli_missing(false) {
            tracing::info!(
                op = "browser.moli.boot_install",
                outcome = "skip",
                "bsk-setup: moli present or not wanted"
            );
            return None;
        }
        tracing::info!(op = "browser.moli.boot_install", path = %self.inputs.moli_path, "bsk-setup: moli missing, installing");
        Some(self.approve(Tool::Moli).await)
    }

    /// The card for this setup's pin of `tool` + inputs. Blocking.
    pub fn card(&self, tool: Tool, reason: &str) -> Result<Message, String> {
        pin_card(self.pin_of(tool)?, &self.inputs, reason)
    }

    /// ✅: install `tool`; a bsk install stops and restarts the supervised daemon around the
    /// swap. Returns the result line.
    pub async fn approve(&self, tool: Tool) -> String {
        let bsk = tool == Tool::Bsk;
        let result = match (self.pin_of(tool), tool.target(&self.inputs)) {
            (Err(e), _) => Err(e),
            (_, None) => Err(format!("no home dir to install {} into", tool.label())),
            (Ok(pin), Some(target)) => {
                if bsk && let Some(d) = &self.daemon {
                    d.stop().await;
                }
                install(&self.http, pin, target).await
            }
        };
        match &result {
            Ok(done) => {
                tracing::info!(tool = tool.label(), path = %done.path.display(), version = %done.version, previous = ?done.previous, "bsk-setup: installed")
            }
            Err(e) => tracing::warn!(tool = tool.label(), error = %e, "bsk-setup: install failed"),
        }
        if bsk && let Some(d) = &self.daemon {
            d.resume();
        }
        outcome_text(tool, &result)
    }
}

/// The supervised `bsk daemon start --foreground` child.
pub struct Daemon {
    configured: String,
    /// `true` = the loop holds off (an install is swapping the exe).
    paused: std::sync::atomic::AtomicBool,
    child: tokio::sync::Mutex<Option<tokio::process::Child>>,
    wake: tokio::sync::Notify,
}

impl Daemon {
    pub fn new(configured: &str) -> Arc<Self> {
        Arc::new(Self {
            configured: configured.to_owned(),
            paused: std::sync::atomic::AtomicBool::new(false),
            child: tokio::sync::Mutex::new(None),
            wake: tokio::sync::Notify::new(),
        })
    }

    /// Kills the running child and holds the loop until [`Daemon::resume`].
    pub async fn stop(&self) {
        self.paused.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().await.take() {
            if let Err(e) = child.kill().await {
                tracing::warn!(error = %e, "bsk-daemon: kill failed");
            }
            tracing::info!(reason = "install", "bsk-daemon: stopped");
        }
    }

    pub fn resume(&self) {
        self.paused
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn spawn(&self) -> Result<tokio::process::Child, String> {
        let exe = browser_status::find_bsk(&self.configured)
            .filter(|p| p.is_file())
            .ok_or_else(|| "bsk not found".to_owned())?;
        let program = common::process::Program::Bsk(exe.clone());
        let std_cmd =
            common::process::plain_command(&program, common::process::ConsoleMode::NoWindow)
                .map_err(|e| format!("start {}: {e}", exe.display()))?;
        let mut cmd = tokio::process::Command::from(std_cmd);
        cmd.args(daemon_args())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd.spawn()
            .map_err(|e| format!("start {}: {e}", exe.display()))
    }
}

/// `bsk daemon start --foreground --daemon-idle 8760h`.
pub fn daemon_args() -> [&'static str; 5] {
    [
        "daemon",
        "start",
        "--foreground",
        "--daemon-idle",
        DAEMON_IDLE,
    ]
}

/// The next wait after a run of `ran`: reset after a healthy run, else double up to the cap.
pub fn next_backoff(current: Duration, ran: Duration) -> Duration {
    if ran >= HEALTHY_RUN {
        BACKOFF_START
    } else {
        (current * 2).clamp(BACKOFF_START, BACKOFF_MAX)
    }
}

/// The supervisor loop (a boot loop when `[browser] bsk_daemon`). A daemon another process
/// already runs makes the child exit at once (bsk's lock): that is a short run, so it backs off.
pub async fn supervise(daemon: Arc<Daemon>) {
    let mut backoff = BACKOFF_START;
    loop {
        if daemon.paused.load(std::sync::atomic::Ordering::SeqCst) {
            daemon.wake.notified().await;
            continue;
        }
        let started = std::time::Instant::now();
        match daemon.spawn() {
            Ok(child) => {
                tracing::info!(pid = ?child.id(), "bsk-daemon: started");
                *daemon.child.lock().await = Some(child);
                let status = loop {
                    let mut slot = daemon.child.lock().await;
                    let Some(child) = slot.as_mut() else {
                        break None;
                    };
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            slot.take();
                            break Some(status);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            tracing::warn!(error = %e, "bsk-daemon: wait failed");
                            slot.take();
                            break None;
                        }
                    }
                    drop(slot);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                };
                let ran = started.elapsed();
                backoff = next_backoff(backoff, ran);
                tracing::warn!(status = ?status, ran_s = ran.as_secs(), wait_s = backoff.as_secs(), "bsk-daemon: exited");
            }
            Err(e) => {
                backoff = next_backoff(backoff, Duration::ZERO);
                tracing::warn!(error = %e, wait_s = backoff.as_secs(), "bsk-daemon: not started");
            }
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            () = daemon.wake.notified() => {}
        }
    }
}
