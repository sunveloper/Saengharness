//! `!agy login`: the Antigravity CLI's own code sign-in (`agy acp --login`), link only.
//!
//! `SSH_CONNECTION` makes the CLI print the Google link instead of opening a browser on the host
//! (behaviour seen by nightly-labs/openbot with CLI 1.5.4; re-implemented here). The bot posts the
//! link, the owner signs in anywhere and sends `!agy login <code>`; the code goes to the CLI's
//! stdin and the CLI's exit code says whether it took. The CLI writes its own token: this module
//! never opens a sign-in file. Neither the link nor the code is logged. The link reply carries a
//! 📋 button ([`components`]) whose modal ([`code_modal`]) hands the code over the same way
//! (`router/agy_login.rs`). Doc: `docs/agy.md#sign-in`.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use regex::Regex;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ButtonStyle;

use super::acp::{ARGS, Launch, Spawn};
use crate::cards::PREFIX;
use crate::kill_job::JobProcs;
use crate::out::{Input, Modal};
use crate::t;

/// Component kind of the link reply's button and its modal (`saengharness:agy_login:<action>`).
pub const KIND: &str = "agy_login";

/// `saengharness:agy_login:<action>`; actions: `paste` (button), `code` (modal submit).
pub fn custom_id(action: &str) -> String {
    format!("{PREFIX}{KIND}:{action}")
}

/// The link reply's 📋 button; it opens [`code_modal`].
// ponytail: no flow id in the custom_id (one flow per bot); an old button after a new
// `!agy login` feeds the new flow. Add a flow id when that ever confuses the owner.
pub fn components() -> Vec<Component> {
    vec![crate::components::row(vec![crate::components::button(
        custom_id("paste"),
        t!(th: "วางโค้ด", en: "Paste code"),
        Some("📋"),
        ButtonStyle::Primary,
        false,
    )])]
}

/// The 📋 modal; its submit comes back as `code` with the pasted text.
pub fn code_modal() -> Modal {
    Modal {
        custom_id: custom_id("code"),
        title: t!(th: "วางโค้ด sign in Gemini", en: "Paste the Gemini sign-in code").into(),
        inputs: vec![Input::required(
            t!(th: "โค้ดจากหน้าเว็บ Google", en: "Code from the Google page"),
            t!(th: "วางโค้ดทั้งหมดที่ได้", en: "Paste the whole code you got"),
            1,
            MAX_CODE_LEN as u16,
        )],
    }
}

/// The reply after the CLI took the code.
pub fn signed_in_text() -> &'static str {
    t!(
        th: "✅ sign in Gemini (agy) แล้ว — ลองส่งข้อความใหม่",
        en: "✅ Gemini (agy) is signed in — send the message again"
    )
}

/// The reply while the CLI checks the code (it may take up to a minute).
pub fn checking_text() -> &'static str {
    t!(
        th: "⏳ กำลังส่ง code ให้ agy ตรวจ…",
        en: "⏳ Handing the code to agy…"
    )
}

/// The flag that turns `agy acp` into the sign-in.
pub const LOGIN_FLAG: &str = "--login";
/// Env that makes the CLI print the link only (no browser on the bot's host).
pub const LINK_ONLY_ENV: (&str, &str) = ("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0");
/// Longest pasted code accepted.
pub const MAX_CODE_LEN: usize = 2048;

/// The bot's one sign-in, set at boot (`lifecycle::wiring`).
// ponytail: process-global so `dispatch::Commands` (built field by field in the smoke tests)
// needs no new field; move it onto `Commands` when those builders get a default.
static INSTALLED: OnceLock<Arc<Login>> = OnceLock::new();

/// Make `login` the one `!agy login` uses; a second call is ignored (false).
pub fn install(login: Arc<Login>) -> bool {
    INSTALLED.set(login).is_ok()
}

/// The installed sign-in; `None` before boot wired it.
pub fn installed() -> Option<Arc<Login>> {
    INSTALLED.get().cloned()
}

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https://[^\s"'<>]+"#).expect("static link regex"));

/// Waits of one flow; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// For the CLI to print the link.
    pub link: Duration,
    /// For the owner's code, after the link was posted.
    pub code: Duration,
    /// For the CLI to exit after the code.
    pub exit: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            link: Duration::from_secs(30),
            code: Duration::from_secs(600),
            exit: Duration::from_secs(60),
        }
    }
}

/// One running sign-in: its link, the code sender and the result receiver.
struct Flow {
    link: String,
    code: Sender<String>,
    done: Receiver<Result<(), String>>,
    alive: Arc<AtomicBool>,
}

/// The sign-in state of the bot (one flow at a time).
pub struct Login {
    launch: Launch,
    spawn: Arc<Spawn>,
    waits: Waits,
    flow: Mutex<Option<Flow>>,
}

/// Sign-in text for an `authRequired` answer (also the `!agy login` usage line).
pub fn sign_in_text() -> String {
    t!(
        th: "🔑 Gemini (agy) ยังไม่ได้ sign in — พิมพ์ `!agy login` บอทจะส่งลิงก์ Google มา เปิดลิงก์ sign in แล้วส่ง `!agy login <code>` กลับมา (หรือ sign in ใน terminal ด้วย `agy` เอง)",
        en: "🔑 Gemini (agy) is not signed in — type `!agy login`, the bot posts a Google link; sign in there and send `!agy login <code>` back (or sign in from a terminal with `agy` itself)"
    )
    .to_owned()
}

/// `authRequired` while the CLI's own log says it could not reach Google: not a sign-out.
pub fn network_text() -> String {
    t!(
        th: "⚠️ Gemini (agy) ติดต่อ Google ไม่ได้ (CLI ตอบ authRequired แต่ log บอกว่า token อาจยังใช้ได้) — เช็กเน็ตแล้วลองใหม่ ยังไม่ต้อง sign in ใหม่",
        en: "⚠️ Gemini (agy) could not reach Google (the CLI answered authRequired, but its log says the token may still be valid) — check the network and retry; no new sign-in needed yet"
    )
    .to_owned()
}

/// The pasted code, trimmed; `Err` = empty, too long or holding control characters.
pub fn clean_code(raw: &str) -> Result<&str, String> {
    let code = raw.trim();
    if code.is_empty() || code.len() > MAX_CODE_LEN || code.chars().any(char::is_control) {
        return Err(t!(
            th: "❌ code ไม่ถูกต้อง — วางเฉพาะ code (หรือ URL หน้าที่ได้) หลัง `!agy login `",
            en: "❌ Not a valid code — paste only the code (or the URL of the page you landed on) after `!agy login `"
        )
        .to_owned());
    }
    Ok(code)
}

/// The first `https://` link in the CLI's output.
pub fn find_link(output: &str) -> Option<String> {
    LINK.find(output).map(|m| m.as_str().to_owned())
}

impl Login {
    /// `launch.args` / `launch.env` are replaced by the sign-in's own.
    pub fn new(mut launch: Launch, spawn: Arc<Spawn>, waits: Waits) -> Self {
        launch.args = ARGS
            .iter()
            .map(|a| (*a).to_owned())
            .chain([LOGIN_FLAG.to_owned()])
            .collect();
        launch.env.retain(|(k, _)| k != LINK_ONLY_ENV.0);
        launch
            .env
            .push((LINK_ONLY_ENV.0.to_owned(), LINK_ONLY_ENV.1.to_owned()));
        launch.job_id = None;
        Self {
            launch,
            spawn,
            waits,
            flow: Mutex::new(None),
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Flow>> {
        self.flow.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A sign-in is running and waits for a code.
    pub fn waiting(&self) -> bool {
        self.slot()
            .as_ref()
            .is_some_and(|flow| flow.alive.load(Ordering::SeqCst))
    }

    /// Start the sign-in (or return the running one's link). Blocking: waits for the link.
    pub fn start(&self) -> Result<String, String> {
        if let Some(flow) = self.slot().as_ref()
            && flow.alive.load(Ordering::SeqCst)
        {
            tracing::info!(outcome = "running", "agy: login link reposted");
            return Ok(flow.link.clone());
        }
        let (link_tx, link_rx) = channel::<Result<String, String>>();
        let (code_tx, code_rx) = channel::<String>();
        let (done_tx, done_rx) = channel::<Result<(), String>>();
        let alive = Arc::new(AtomicBool::new(true));
        let (launch, spawn, waits, alive_flag) = (
            self.launch.clone(),
            self.spawn.clone(),
            self.waits,
            alive.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("agy-login".into())
            .spawn(move || {
                let result = run_flow(&launch, &*spawn, waits, &link_tx, &code_rx);
                alive_flag.store(false, Ordering::SeqCst);
                // silent-ok: nobody waits once the flow was replaced or the code never came
                let _ = done_tx.send(result);
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "agy: login thread not started");
            return Err(failed_text(&e.to_string()));
        }
        match link_rx.recv() {
            Ok(Ok(link)) => {
                tracing::info!(outcome = "link", "agy: login started");
                *self.slot() = Some(Flow {
                    link: link.clone(),
                    code: code_tx,
                    done: done_rx,
                    alive,
                });
                Ok(link)
            }
            Ok(Err(e)) => Err(e),
            Err(e) => {
                tracing::error!(error = %e, op = "link wait", "agy: login failed");
                Err(failed_text("sign-in thread ended"))
            }
        }
    }

    /// Hand the owner's code to the running sign-in and wait for the CLI's verdict. Blocking.
    pub fn submit(&self, raw: &str) -> Result<(), String> {
        let code = clean_code(raw)?;
        let Some(flow) = self.slot().take() else {
            tracing::info!(outcome = "no flow", "agy: login code refused");
            return Err(t!(
                th: "ℹ️ ไม่มีการ sign in ที่รอ code อยู่ — พิมพ์ `!agy login` ก่อน",
                en: "ℹ️ No sign-in is waiting for a code — type `!agy login` first"
            )
            .to_owned());
        };
        if flow.code.send(code.to_owned()).is_err() {
            tracing::warn!(outcome = "expired", "agy: login code refused");
            return Err(expired_text());
        }
        let limit = self.waits.exit + Duration::from_secs(5);
        match flow.done.recv_timeout(limit) {
            Ok(result) => result,
            Err(e) => {
                tracing::warn!(error = %e, op = "verdict wait", "agy: login failed");
                Err(failed_text("no verdict from the sign-in"))
            }
        }
    }
}

/// A code for a sign-in that ended (timeout, used up, restart).
pub fn expired_text() -> String {
    t!(
        th: "⏱️ การ sign in หมดเวลาแล้ว — พิมพ์ `!agy login` ใหม่",
        en: "⏱️ The sign-in expired — type `!agy login` again"
    )
    .to_owned()
}

fn failed_text(detail: &str) -> String {
    t!(
        th: format!("❌ sign in Gemini (agy) ไม่สำเร็จ: {detail}"),
        en: format!("❌ Gemini (agy) sign-in failed: {detail}")
    )
}

/// The whole flow on its own thread (the process handle stays here): spawn, link, code, exit.
fn run_flow(
    launch: &Launch,
    spawn: &Spawn,
    waits: Waits,
    link_tx: &Sender<Result<String, String>>,
    code_rx: &Receiver<String>,
) -> Result<(), String> {
    let procs = JobProcs::default();
    let mut conn = match spawn(launch, &procs) {
        Ok(conn) => conn,
        Err(e) => {
            tracing::error!(error = %e, op = "spawn", "agy: login failed");
            let text = failed_text(&e.to_string());
            // silent-ok: `start` waits on this channel
            let _ = link_tx.send(Err(text.clone()));
            return Err(text);
        }
    };
    let output = Arc::new(Mutex::new(String::new()));
    let sink = output.clone();
    let mut reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
    let read = std::thread::Builder::new()
        .name("agy-login-out".into())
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
        .inspect_err(|e| tracing::warn!(error = %e, "agy: login output reader not started"))
        .ok();
    let stderr = conn.stderr.clone();
    let seen = || {
        let out = output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        out + &stderr.lock().unwrap_or_else(PoisonError::into_inner)
    };
    let end = Instant::now() + waits.link;
    let link = loop {
        if let Some(link) = find_link(&seen()) {
            break Some(link);
        }
        if Instant::now() >= end {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let Some(link) = link else {
        (conn.kill)();
        let text = failed_text("the CLI printed no sign-in link");
        tracing::warn!(
            op = "link",
            ms = waits.link.as_millis() as u64,
            len = seen().len(),
            "agy: login failed"
        );
        // silent-ok: `start` waits on this channel
        let _ = link_tx.send(Err(text.clone()));
        return Err(text);
    };
    // silent-ok: `start` waits on this channel
    let _ = link_tx.send(Ok(link));
    let Ok(code) = code_rx.recv_timeout(waits.code) else {
        (conn.kill)();
        tracing::info!(
            outcome = "expired",
            ms = waits.code.as_millis() as u64,
            "agy: login ended"
        );
        return Err(expired_text());
    };
    let wrote = conn
        .writer
        .write_all(format!("{code}\n").as_bytes())
        .and_then(|()| conn.writer.flush());
    if let Err(e) = wrote {
        (conn.kill)();
        tracing::error!(op = "code write", error = %e, "agy: login failed");
        return Err(failed_text(&e.to_string()));
    }
    let code = (conn.wait)(waits.exit);
    (conn.kill)();
    match code {
        Some(0) => {
            tracing::info!(outcome = "signed in", "agy: login done");
            Ok(())
        }
        Some(c) => {
            drain_reader(reader_thread);
            let tail = common::text::clip_chars(seen().trim(), 300).to_owned();
            tracing::warn!(op = "exit", code = c, len = tail.len(), "agy: login failed");
            Err(failed_text(&format!(
                "exit {c}{}",
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", redact_links(&tail))
                }
            )))
        }
        None => {
            tracing::warn!(op = "exit", outcome = "timeout", "agy: login failed");
            Err(failed_text("the CLI did not finish after the code"))
        }
    }
}

/// After the CLI exited, give the `agy-login-out` thread (up to 500 ms) time to push the last bytes
/// before the output tail is read; the kill already closed the pipe, so it ends at once.
fn drain_reader(reader: Option<std::thread::JoinHandle<()>>) {
    let Some(reader) = reader else { return };
    let start = Instant::now();
    while !reader.is_finished() && start.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(5));
    }
    tracing::info!(
        op = "login.reader_drain",
        ms = start.elapsed().as_millis() as u64,
        finished = reader.is_finished(),
        "agy: login output drained"
    );
}

/// The CLI output with its links cut (a sign-in link must not land in a reply twice).
fn redact_links(text: &str) -> String {
    LINK.replace_all(text, "<link>").into_owned()
}
