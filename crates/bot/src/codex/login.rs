//! `!codex login` / `!codex logout`: the Codex CLI's own device sign-in and sign-out.
//!
//! Login spawns `codex [-c ..] app-server`, `initialize`, `account/login/start {type:
//! "chatgptDeviceCode"}` -> `{loginId, userCode, verificationUrl}`, hands URL + code to the caller
//! (posted to Discord), then waits for `account/login/completed` (polling `account/read` every
//! [`Waits::poll`]) up to `CODEX_LOGIN_TIMEOUT_S`; past it `account/login/cancel {loginId}`. A
//! server without the method (`-32601`) falls back to `codex login --device-auth` and scrapes the
//! URL + code from its output. The CLI writes its own token: this module never opens
//! `$CODEX_HOME/auth.json`. The code and the URL query are never logged (URL host only).
//! Doc: `docs/codex-cli.md#sign-in`.

use std::io::Read;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agy::acp::{Conn, Launch, Spawn};
use crate::codex::app_server::{AppServerClient, CodexError, METHOD_NOT_FOUND};
use crate::grok::login::{DeviceCode, drain_reader, scrape, url_host};
use crate::kill_job::JobProcs;
use crate::t;

/// argv of the CLI fallback sign-in (after the `-c` overrides).
pub const CLI_LOGIN_ARGS: [&str; 2] = ["login", "--device-auth"];
/// argv of the sign-out.
pub const LOGOUT_ARGS: [&str; 1] = ["logout"];

/// Waits of one flow; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// For the CLI fallback to print the URL (and code), and for the app-server handshake.
    pub prompt: Duration,
    /// For the sign-in to finish once the URL was posted (`CODEX_LOGIN_TIMEOUT_S`).
    pub exit: Duration,
    /// Between two `account/read` polls.
    pub poll: Duration,
}

impl Waits {
    pub fn new(login_timeout_s: i64) -> Self {
        Self {
            prompt: Duration::from_secs(30),
            exit: Duration::from_secs(u64::try_from(login_timeout_s).unwrap_or(600)),
            poll: Duration::from_secs(5),
        }
    }
}

/// The bot's one sign-in, set at boot (`lifecycle::wiring`).
// ponytail: process-global like `grok::login::INSTALLED` so `dispatch::Commands` needs no field.
static INSTALLED: OnceLock<Arc<Login>> = OnceLock::new();

/// Make `login` the one `!codex login` uses; a second call is ignored (false).
pub fn install(login: Arc<Login>) -> bool {
    INSTALLED.set(login).is_ok()
}

/// The installed sign-in; `None` before boot wired it.
pub fn installed() -> Option<Arc<Login>> {
    INSTALLED.get().cloned()
}

/// Sign-in text for an auth failure of a turn.
pub fn sign_in_text() -> String {
    t!(
        th: "🔑 ChatGPT (Codex CLI) ยังไม่ได้ sign in — พิมพ์ `!codex login` บอทจะส่งลิงก์กับโค้ดมา เปิดลิงก์ใส่โค้ดแล้วรอบอทยืนยัน (หรือ `codex login` ใน terminal เอง)",
        en: "🔑 ChatGPT (Codex CLI) is not signed in — type `!codex login`, the bot posts a link and a code; open the link, enter the code and wait for the bot's confirmation (or run `codex login` in a terminal)"
    )
    .to_owned()
}

/// The reply that carries the device URL and code.
pub fn prompt_text(device: &DeviceCode) -> String {
    match &device.code {
        Some(code) => t!(
            th: format!("🔑 เปิดลิงก์นี้แล้วใส่โค้ด `{code}` เพื่อ sign in ChatGPT (Codex CLI):\n<{}>\nบอทจะบอกเมื่อ sign in เสร็จ", device.url),
            en: format!("🔑 Open this link and enter the code `{code}` to sign in to ChatGPT (Codex CLI):\n<{}>\nThe bot reports when the sign-in finishes", device.url)
        ),
        None => t!(
            th: format!("🔑 เปิดลิงก์นี้เพื่อ sign in ChatGPT (Codex CLI):\n<{}>\nบอทจะบอกเมื่อ sign in เสร็จ", device.url),
            en: format!("🔑 Open this link to sign in to ChatGPT (Codex CLI):\n<{}>\nThe bot reports when the sign-in finishes", device.url)
        ),
    }
}

pub fn signed_in_text() -> &'static str {
    t!(
        th: "✅ sign in ChatGPT (Codex CLI) แล้ว — ลองส่งข้อความใหม่",
        en: "✅ ChatGPT (Codex CLI) is signed in — send the message again"
    )
}

pub fn signed_out_text() -> &'static str {
    t!(th: "✅ sign out ChatGPT (Codex CLI) แล้ว", en: "✅ ChatGPT (Codex CLI) is signed out")
}

pub fn failed_text(detail: &str) -> String {
    t!(
        th: format!("❌ sign in ChatGPT (Codex CLI) ไม่สำเร็จ: {detail}"),
        en: format!("❌ ChatGPT (Codex CLI) sign-in failed: {detail}")
    )
}

fn logout_failed_text(detail: &str) -> String {
    t!(
        th: format!("❌ sign out ChatGPT (Codex CLI) ไม่สำเร็จ: {detail}"),
        en: format!("❌ ChatGPT (Codex CLI) sign-out failed: {detail}")
    )
}

fn busy_text() -> &'static str {
    t!(
        th: "ℹ️ กำลัง sign in ChatGPT (Codex CLI) อยู่แล้ว — ทำตามลิงก์ก่อนหน้าให้เสร็จ หรือรอให้หมดเวลา",
        en: "ℹ️ A ChatGPT (Codex CLI) sign-in is already running — finish it at the earlier link, or wait for it to time out"
    )
}

fn timeout_text(waits: Waits) -> String {
    failed_text(&format!(
        "no sign-in within {} s (`CODEX_LOGIN_TIMEOUT_S`)",
        waits.exit.as_secs()
    ))
}

/// The verdict of a sign-in once the URL was posted: `Ok` = signed in, `Err` = reply text.
pub type Verdict = Receiver<Result<(), String>>;

/// The sign-in / sign-out runner of the bot (one sign-in at a time).
pub struct Login {
    launch: Launch,
    /// `-c` overrides placed before every subcommand.
    overrides: Vec<String>,
    spawn: Arc<Spawn>,
    waits: Waits,
    running: Arc<Mutex<bool>>,
}

/// One spawned process, its kill run once on drop.
struct Proc(Conn);

impl Drop for Proc {
    fn drop(&mut self) {
        (self.0.kill)();
    }
}

impl Login {
    /// `launch.args` / `job_id` are replaced per command.
    pub fn new(
        mut launch: Launch,
        overrides: Vec<String>,
        spawn: Arc<Spawn>,
        waits: Waits,
    ) -> Self {
        launch.job_id = None;
        Self {
            launch,
            overrides,
            spawn,
            waits,
            running: Arc::new(Mutex::new(false)),
        }
    }

    fn launch(&self, args: &[&str]) -> Launch {
        let mut argv = crate::codex::config::command_args(&self.overrides);
        argv.pop(); // `app-server`
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        Launch {
            args: argv,
            ..self.launch.clone()
        }
    }

    /// Start the device sign-in. Blocking until URL + code are known (or the flow failed):
    /// returns them and the verdict receiver the caller waits on. The process lives on its own
    /// thread for the whole flow.
    pub fn start(&self) -> Result<(DeviceCode, Verdict), String> {
        {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            if *running {
                tracing::info!(outcome = "busy", "codex: login refused");
                return Err(busy_text().to_owned());
            }
            *running = true;
        }
        let (prompt_tx, prompt_rx) = channel::<DeviceCode>();
        let (done_tx, done_rx) = channel::<Result<(), String>>();
        let (server, cli, spawn, waits, running) = (
            self.launch(&["app-server"]),
            self.launch(&CLI_LOGIN_ARGS),
            self.spawn.clone(),
            self.waits,
            self.running.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("codex-login".into())
            .spawn(move || {
                let result = match server_flow(&server, &*spawn, waits, &prompt_tx) {
                    Flow::Done(r) => r,
                    Flow::Fallback => cli_flow(&cli, &*spawn, waits, &prompt_tx),
                };
                // Cleared before the verdict goes out: a caller that saw it may start again.
                *running.lock().unwrap_or_else(PoisonError::into_inner) = false;
                // silent-ok: the caller may have stopped waiting
                let _ = done_tx.send(result);
            });
        if let Err(e) = spawned {
            *self.running.lock().unwrap_or_else(PoisonError::into_inner) = false;
            tracing::error!(error = %e, "codex: login thread not started");
            return Err(failed_text(&e.to_string()));
        }
        match prompt_rx.recv() {
            Ok(device) => Ok((device, done_rx)),
            // No URL: the flow ended; its verdict is the reply.
            Err(_) => Err(match done_rx.recv() {
                Ok(Err(text)) => text,
                Ok(Ok(())) => signed_in_text().to_owned(),
                Err(e) => {
                    tracing::error!(error = %e, op = "prompt wait", "codex: login failed");
                    failed_text("sign-in thread ended")
                }
            }),
        }
    }

    /// `codex logout`. Blocking (at most 60 s).
    pub fn logout(&self) -> Result<(), String> {
        let procs = JobProcs::default();
        let conn = (self.spawn)(&self.launch(&LOGOUT_ARGS), &procs).map_err(|e| {
            tracing::error!(op = "spawn", error = %e, kind = ?e.kind(), "codex: logout failed");
            logout_failed_text(&e.to_string())
        })?;
        let mut p = Proc(conn);
        let code = (p.0.wait)(Duration::from_secs(60));
        (p.0.kill)();
        // Read after the kill: the pipe is closed by then, so this never blocks.
        let mut out = String::new();
        // silent-ok: stdout is only the failure detail; an unreadable one is left empty
        let _ = p.0.reader.read_to_string(&mut out);
        match code {
            Some(0) => {
                tracing::info!(outcome = "signed out", "codex: logout done");
                Ok(())
            }
            Some(c) => {
                let tail = out + &p.0.stderr_text();
                let tail = common::text::clip_chars(tail.trim(), 300).to_owned();
                tracing::warn!(code = c, len = tail.len(), "codex: logout failed");
                Err(logout_failed_text(&format!("exit {c} — {tail}")))
            }
            None => {
                tracing::warn!(outcome = "timeout", "codex: logout failed");
                Err(logout_failed_text("the CLI did not finish within 60 s"))
            }
        }
    }
}

enum Flow {
    Done(Result<(), String>),
    /// `account/login/start` is not served: use `codex login --device-auth`.
    Fallback,
}

/// The app-server device flow on one thread.
fn server_flow(
    launch: &Launch,
    spawn: &Spawn,
    waits: Waits,
    prompt_tx: &Sender<DeviceCode>,
) -> Flow {
    let procs = JobProcs::default();
    let mut conn = match spawn(launch, &procs) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(op = "spawn", error = %e, kind = ?e.kind(), "codex: login failed");
            return Flow::Done(Err(failed_text(&e.to_string())));
        }
    };
    let reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
    let writer = std::mem::replace(&mut conn.writer, Box::new(std::io::sink()));
    let stderr = conn.stderr.clone();
    let _proc = Proc(conn);
    let mut client = AppServerClient::new(reader, writer);
    client.stderr = Some(stderr);
    let fail = |op: &str, e: &CodexError| {
        tracing::warn!(op, error = %e, "codex: login failed");
        Flow::Done(Err(failed_text(&e.to_string())))
    };
    if let Err(e) = client.initialize() {
        return fail("initialize", &e);
    }
    let started = match client.request("account/login/start", json!({"type": "chatgptDeviceCode"}))
    {
        Ok(r) => r,
        Err(CodexError::Rpc { code, .. }) if code == METHOD_NOT_FOUND => {
            tracing::info!(
                next = "codex login --device-auth",
                "codex: login start not served"
            );
            return Flow::Fallback;
        }
        Err(e) => return fail("account/login/start", &e),
    };
    let s = |k: &str| started.get(k).and_then(Value::as_str).map(str::to_owned);
    let (Some(url), login_id) = (s("verificationUrl"), s("loginId")) else {
        tracing::warn!(
            op = "account/login/start",
            "codex: login answer without verificationUrl"
        );
        return Flow::Done(Err(failed_text("the CLI sent no sign-in link")));
    };
    tracing::info!(
        host = url_host(&url),
        has_code = s("userCode").is_some(),
        "codex: login started"
    );
    // silent-ok: `start` waits on this channel
    let _ = prompt_tx.send(DeviceCode {
        url,
        code: s("userCode"),
    });
    let end = Instant::now() + waits.exit;
    loop {
        let now = Instant::now();
        if now >= end {
            break;
        }
        match client.wait_notification("account/login/completed", (now + waits.poll).min(end)) {
            Ok(Some(done)) => {
                if done.get("success").and_then(Value::as_bool) == Some(true) {
                    tracing::info!(
                        outcome = "signed in",
                        via = "notification",
                        "codex: login done"
                    );
                    return Flow::Done(Ok(()));
                }
                let detail = done
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("the sign-in was not completed")
                    .to_owned();
                tracing::warn!(op = "completed", error = %detail, "codex: login failed");
                return Flow::Done(Err(failed_text(&detail)));
            }
            Ok(None) => match client.request("account/read", json!({"refreshToken": false})) {
                Ok(r) if r.get("account").is_some_and(|a| !a.is_null()) => {
                    tracing::info!(
                        outcome = "signed in",
                        via = "account/read",
                        "codex: login done"
                    );
                    return Flow::Done(Ok(()));
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(op = "account/read", error = %e, next = "keep waiting", "codex: login poll failed")
                }
            },
            Err(e) => return fail("wait", &e),
        }
    }
    tracing::warn!(
        op = "exit",
        outcome = "timeout",
        ms = waits.exit.as_millis() as u64,
        next = "account/login/cancel",
        "codex: login failed"
    );
    if let Some(id) = login_id
        && let Err(e) = client.request("account/login/cancel", json!({"loginId": id}))
    {
        tracing::warn!(op = "account/login/cancel", error = %e, "codex: login cancel failed");
    }
    Flow::Done(Err(timeout_text(waits)))
}

/// The CLI fallback: `codex login --device-auth`, URL + code scraped from its output, exit 0 =
/// signed in.
fn cli_flow(
    launch: &Launch,
    spawn: &Spawn,
    waits: Waits,
    prompt_tx: &Sender<DeviceCode>,
) -> Result<(), String> {
    let procs = JobProcs::default();
    let mut conn = spawn(launch, &procs).map_err(|e| {
        tracing::error!(op = "spawn", via = "cli", error = %e, kind = ?e.kind(), "codex: login failed");
        failed_text(&e.to_string())
    })?;
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    let mut reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
    let read = std::thread::Builder::new()
        .name("codex-login-out".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
    let mut reader_thread = read
        .inspect_err(|e| tracing::warn!(error = %e, "codex: login output reader not started"))
        .ok();
    let mut p = Proc(conn);
    let text =
        |p: &Proc| out.lock().unwrap_or_else(PoisonError::into_inner).clone() + &p.0.stderr_text();
    let end = Instant::now() + waits.prompt;
    let mut exited = None;
    let device = loop {
        if let Some(d) = scrape(&text(&p)).filter(|d| d.code.is_some()) {
            break Some(d);
        }
        if exited.is_some() || Instant::now() >= end {
            if exited.is_some() {
                // Close the pipe, then let the reader push the last bytes before the final scrape.
                (p.0.kill)();
                drain_reader(reader_thread.take());
            }
            break scrape(&text(&p));
        }
        exited = (p.0.wait)(Duration::from_millis(50));
    };
    let Some(device) = device else {
        tracing::warn!(op = "prompt", via = "cli", code = ?exited, "codex: login failed");
        return Err(failed_text(&match exited {
            Some(c) => format!("exit {c}"),
            None => "the CLI printed no sign-in link".to_owned(),
        }));
    };
    tracing::info!(
        host = url_host(&device.url),
        has_code = device.code.is_some(),
        via = "cli",
        "codex: login started"
    );
    // silent-ok: `start` waits on this channel
    let _ = prompt_tx.send(device);
    match exited.or_else(|| (p.0.wait)(waits.exit)) {
        Some(0) => {
            tracing::info!(outcome = "signed in", via = "cli", "codex: login done");
            Ok(())
        }
        Some(c) => {
            tracing::warn!(op = "exit", via = "cli", code = c, "codex: login failed");
            Err(failed_text(&format!("exit {c}")))
        }
        None => {
            tracing::warn!(
                op = "exit",
                via = "cli",
                outcome = "timeout",
                "codex: login failed"
            );
            Err(timeout_text(waits))
        }
    }
}
