//! `!grok login` / `!grok logout`: the Grok CLI's own device sign-in and sign-out.
//!
//! Login spawns `grok --no-auto-update login --device-auth`, scrapes the verification URL and the
//! user code from its output, hands them to the caller (posted to Discord), then waits for the CLI
//! to exit (`GROK_LOGIN_TIMEOUT_S`): exit 0 = signed in. The device flow completes in the browser;
//! nothing goes to the CLI's stdin. The CLI writes its own token: this module never opens a sign-in
//! file. The code and the URL query are never logged (URL host only). Doc: `docs/grok-cli.md#sign-in`.

use std::io::Read;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::agy::acp::{Launch, Spawn};
use crate::kill_job::JobProcs;
use crate::t;

/// argv of the sign-in.
pub const LOGIN_ARGS: [&str; 3] = [super::NO_AUTO_UPDATE, "login", "--device-auth"];
/// argv of the sign-out.
pub const LOGOUT_ARGS: [&str; 2] = [super::NO_AUTO_UPDATE, "logout"];

/// What the owner needs to finish the device sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub url: String,
    /// `None` = the CLI printed no separate code (the URL carries it).
    pub code: Option<String>,
}

/// Waits of one flow; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// For the CLI to print the URL (and code).
    pub prompt: Duration,
    /// For the CLI to exit once the URL was posted (`GROK_LOGIN_TIMEOUT_S`).
    pub exit: Duration,
}

impl Waits {
    pub fn new(login_timeout_s: i64) -> Self {
        Self {
            prompt: Duration::from_secs(30),
            exit: Duration::from_secs(u64::try_from(login_timeout_s).unwrap_or(600)),
        }
    }
}

static ANSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").expect("static ansi regex"));
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https://[^\s"'<>)\]]+"#).expect("static url regex"));
/// A code after a word naming it (`code: ABCD-EFGH`, `enter the code ABCD-1234`).
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bcode\b[^A-Za-z0-9\n]{0,12}(?:is\s+)?([A-Z0-9]{3,10}(?:-[A-Z0-9]{3,10})*)\b")
        .expect("static code regex")
});
/// A code in the URL query (`verification_uri_complete`).
static URL_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[?&](?:user_code|code)=([A-Za-z0-9-]{4,})").expect("static url code regex")
});

/// The first `https://` URL and the user code in the CLI's output (ANSI codes stripped). The code
/// is a word after `code`, else the URL's `user_code` / `code` query value. `None` = no URL yet.
pub fn scrape(output: &str) -> Option<DeviceCode> {
    let clean = ANSI.replace_all(output, "");
    let url = URL
        .find(&clean)?
        .as_str()
        .trim_end_matches(['.', ','])
        .to_owned();
    let code = CODE
        .captures_iter(&clean)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        // A code word holds a digit or a dash: `code ABCD-EFGH`, never `code expires`.
        .find(|c| c.chars().any(|ch| ch.is_ascii_digit() || ch == '-'))
        .map(str::to_owned)
        .or_else(|| URL_CODE.captures(&url).map(|c| c[1].to_owned()));
    Some(DeviceCode { url, code })
}

/// The URL's host, the only part of it a log line carries.
pub fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

/// The bot's one sign-in, set at boot (`lifecycle::wiring`).
// ponytail: process-global like `agy::login::INSTALLED` so `dispatch::Commands` needs no field.
static INSTALLED: OnceLock<Arc<Login>> = OnceLock::new();

/// Make `login` the one `!grok login` uses; a second call is ignored (false).
pub fn install(login: Arc<Login>) -> bool {
    INSTALLED.set(login).is_ok()
}

/// The installed sign-in; `None` before boot wired it.
pub fn installed() -> Option<Arc<Login>> {
    INSTALLED.get().cloned()
}

/// Sign-in text for an `authRequired` answer.
pub fn sign_in_text() -> String {
    t!(
        th: "🔑 Grok ยังไม่ได้ sign in — พิมพ์ `!grok login` บอทจะส่งลิงก์กับโค้ดมา เปิดลิงก์ใส่โค้ดแล้วรอบอทยืนยัน (หรือ `grok login` ใน terminal เอง)",
        en: "🔑 Grok is not signed in — type `!grok login`, the bot posts a link and a code; open the link, enter the code and wait for the bot's confirmation (or run `grok login` in a terminal)"
    )
    .to_owned()
}

/// The reply that carries the device URL and code.
pub fn prompt_text(device: &DeviceCode) -> String {
    match &device.code {
        Some(code) => t!(
            th: format!("🔑 เปิดลิงก์นี้แล้วใส่โค้ด `{code}` เพื่อ sign in Grok:\n<{}>\nบอทจะบอกเมื่อ sign in เสร็จ", device.url),
            en: format!("🔑 Open this link and enter the code `{code}` to sign in to Grok:\n<{}>\nThe bot reports when the sign-in finishes", device.url)
        ),
        None => t!(
            th: format!("🔑 เปิดลิงก์นี้เพื่อ sign in Grok:\n<{}>\nบอทจะบอกเมื่อ sign in เสร็จ", device.url),
            en: format!("🔑 Open this link to sign in to Grok:\n<{}>\nThe bot reports when the sign-in finishes", device.url)
        ),
    }
}

pub fn signed_in_text() -> &'static str {
    t!(
        th: "✅ sign in Grok แล้ว — ลองส่งข้อความใหม่",
        en: "✅ Grok is signed in — send the message again"
    )
}

pub fn signed_out_text() -> &'static str {
    t!(th: "✅ sign out Grok แล้ว", en: "✅ Grok is signed out")
}

pub fn failed_text(detail: &str) -> String {
    t!(
        th: format!("❌ sign in Grok ไม่สำเร็จ: {detail}"),
        en: format!("❌ Grok sign-in failed: {detail}")
    )
}

fn logout_failed_text(detail: &str) -> String {
    t!(
        th: format!("❌ sign out Grok ไม่สำเร็จ: {detail}"),
        en: format!("❌ Grok sign-out failed: {detail}")
    )
}

fn busy_text() -> &'static str {
    t!(
        th: "ℹ️ กำลัง sign in Grok อยู่แล้ว — ทำตามลิงก์ก่อนหน้าให้เสร็จ หรือรอให้หมดเวลา",
        en: "ℹ️ A Grok sign-in is already running — finish it at the earlier link, or wait for it to time out"
    )
}

/// The CLI's verdict of a sign-in once the URL was posted: `Ok` = exit 0, `Err` = reply text.
pub type Verdict = Receiver<Result<(), String>>;

/// The sign-in / sign-out runner of the bot (one sign-in at a time).
pub struct Login {
    launch: Launch,
    spawn: Arc<Spawn>,
    waits: Waits,
    running: Arc<Mutex<bool>>,
}

/// Output of a spawned CLI so far: stdout (read here) plus its stderr buffer.
struct Output {
    out: Arc<Mutex<String>>,
    err: Arc<Mutex<String>>,
}

impl Output {
    fn text(&self) -> String {
        let out = self
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        out + &self.err.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Login {
    /// `launch.args` / `job_id` are replaced per command.
    pub fn new(mut launch: Launch, spawn: Arc<Spawn>, waits: Waits) -> Self {
        launch.job_id = None;
        Self {
            launch,
            spawn,
            waits,
            running: Arc::new(Mutex::new(false)),
        }
    }

    fn launch(&self, args: &[&str]) -> Launch {
        Launch {
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            ..self.launch.clone()
        }
    }

    /// Start the device sign-in. Blocking until the CLI printed its URL (or failed): returns the
    /// URL + code and the verdict receiver the caller waits on. The process lives on its own
    /// thread for the whole flow.
    pub fn start(&self) -> Result<(DeviceCode, Verdict), String> {
        {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            if *running {
                tracing::info!(outcome = "busy", "grok: login refused");
                return Err(busy_text().to_owned());
            }
            *running = true;
        }
        let (prompt_tx, prompt_rx) = channel::<DeviceCode>();
        let (done_tx, done_rx) = channel::<Result<(), String>>();
        let (launch, spawn, waits, running) = (
            self.launch(&LOGIN_ARGS),
            self.spawn.clone(),
            self.waits,
            self.running.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("grok-login".into())
            .spawn(move || {
                let result = run_flow(&launch, &*spawn, waits, &prompt_tx);
                // Cleared before the verdict goes out: a caller that saw it may start again.
                *running.lock().unwrap_or_else(PoisonError::into_inner) = false;
                // silent-ok: the caller may have stopped waiting
                let _ = done_tx.send(result);
            });
        if let Err(e) = spawned {
            *self.running.lock().unwrap_or_else(PoisonError::into_inner) = false;
            tracing::error!(error = %e, "grok: login thread not started");
            return Err(failed_text(&e.to_string()));
        }
        match prompt_rx.recv() {
            Ok(device) => Ok((device, done_rx)),
            // No URL: the flow ended; its verdict is the reply.
            Err(_) => Err(match done_rx.recv() {
                Ok(Err(text)) => text,
                Ok(Ok(())) => signed_in_text().to_owned(),
                Err(e) => {
                    tracing::error!(error = %e, op = "prompt wait", "grok: login failed");
                    failed_text("sign-in thread ended")
                }
            }),
        }
    }

    /// `grok --no-auto-update logout`. Blocking (at most 60 s).
    pub fn logout(&self) -> Result<(), String> {
        let procs = JobProcs::default();
        let mut conn = (self.spawn)(&self.launch(&LOGOUT_ARGS), &procs).map_err(|e| {
            tracing::error!(op = "spawn", error = %e, kind = ?e.kind(), "grok: logout failed");
            logout_failed_text(&e.to_string())
        })?;
        let code = (conn.wait)(Duration::from_secs(60));
        (conn.kill)();
        // Read after the kill: the pipe is closed by then, so this never blocks.
        let mut out = String::new();
        // silent-ok: stdout is only the failure detail; an unreadable one is left empty
        let _ = conn.reader.read_to_string(&mut out);
        match code {
            Some(0) => {
                tracing::info!(outcome = "signed out", "grok: logout done");
                Ok(())
            }
            Some(c) => {
                let tail = out + &conn.stderr_text();
                let tail = common::text::clip_chars(tail.trim(), 300).to_owned();
                tracing::warn!(code = c, len = tail.len(), "grok: logout failed");
                Err(logout_failed_text(&format!("exit {c} — {tail}")))
            }
            None => {
                tracing::warn!(outcome = "timeout", "grok: logout failed");
                Err(logout_failed_text("the CLI did not finish within 60 s"))
            }
        }
    }
}

/// The whole sign-in on one thread (the process handle stays here): spawn, URL (+ code) sent on
/// `prompt_tx`, wait for the exit. Returns the verdict.
fn run_flow(
    launch: &Launch,
    spawn: &Spawn,
    waits: Waits,
    prompt_tx: &std::sync::mpsc::Sender<DeviceCode>,
) -> Result<(), String> {
    let procs = JobProcs::default();
    let mut conn = spawn(launch, &procs).map_err(|e| {
        tracing::error!(op = "spawn", error = %e, kind = ?e.kind(), "grok: login failed");
        failed_text(&e.to_string())
    })?;
    let output = Output {
        out: Arc::new(Mutex::new(String::new())),
        err: conn.stderr.clone(),
    };
    let sink = output.out.clone();
    let mut reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
    let read = std::thread::Builder::new()
        .name("grok-login-out".into())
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
    let reader_thread = read
        .inspect_err(|e| tracing::warn!(error = %e, "grok: login output reader not started"))
        .ok();
    let end = Instant::now() + waits.prompt;
    let mut seen: Option<(DeviceCode, Instant)> = None;
    let mut exited = None;
    let device = loop {
        let found = scrape(&output.text());
        match (&found, &seen) {
            (Some(d), _) if d.code.is_some() => break found,
            // A URL without a code yet: give the code line one more second.
            (Some(d), None) => seen = Some((d.clone(), Instant::now())),
            (_, Some((d, at))) if at.elapsed() >= Duration::from_secs(1) => break Some(d.clone()),
            _ => {}
        }
        if exited.is_some() || Instant::now() >= end {
            break seen.map(|(d, _)| d);
        }
        // Exited before printing a URL (already signed in, or an error): one more scrape.
        exited = (conn.wait)(Duration::from_millis(50));
    };
    let Some(device) = device else {
        (conn.kill)();
        if exited.is_some() {
            drain_reader(reader_thread);
        }
        let tail = common::text::clip_chars(output.text().trim(), 300).to_owned();
        tracing::warn!(
            op = "prompt",
            code = ?exited,
            ms = waits.prompt.as_millis() as u64,
            len = tail.len(),
            "grok: login failed"
        );
        return Err(match exited {
            Some(code) => exit_text(code, &tail),
            None => failed_text("the CLI printed no sign-in link"),
        });
    };
    tracing::info!(
        host = url_host(&device.url),
        has_code = device.code.is_some(),
        "grok: login started"
    );
    // silent-ok: `start` waits on this channel
    let _ = prompt_tx.send(device);
    let code = exited.or_else(|| (conn.wait)(waits.exit));
    (conn.kill)();
    match code {
        Some(0) => {
            tracing::info!(outcome = "signed in", "grok: login done");
            Ok(())
        }
        Some(c) => {
            drain_reader(reader_thread);
            let tail = common::text::clip_chars(output.text().trim(), 300).to_owned();
            tracing::warn!(
                op = "exit",
                code = c,
                len = tail.len(),
                "grok: login failed"
            );
            Err(exit_text(c, &tail))
        }
        None => {
            tracing::warn!(
                op = "exit",
                outcome = "timeout",
                ms = waits.exit.as_millis() as u64,
                "grok: login failed"
            );
            Err(failed_text(&format!(
                "no sign-in within {} s (`GROK_LOGIN_TIMEOUT_S`)",
                waits.exit.as_secs()
            )))
        }
    }
}

/// After the CLI exited, give the `grok-login-out` thread (up to 500 ms) time to push the last
/// bytes before the output tail is read; the kill already closed the pipe, so it ends at once.
pub(crate) fn drain_reader(reader: Option<std::thread::JoinHandle<()>>) {
    let Some(reader) = reader else { return };
    let start = Instant::now();
    while !reader.is_finished() && start.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(5));
    }
    tracing::info!(
        op = "login.reader_drain",
        ms = start.elapsed().as_millis() as u64,
        finished = reader.is_finished(),
        "grok: login output drained"
    );
}

/// A failed exit, with the output's links cut (a sign-in URL must not land in a reply twice).
fn exit_text(code: i32, tail: &str) -> String {
    let tail = URL.replace_all(tail, "<link>");
    failed_text(&if tail.is_empty() {
        format!("exit {code}")
    } else {
        format!("exit {code} — {tail}")
    })
}
