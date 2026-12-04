//! Error webhook: post every ERROR event to a Discord webhook as one embed (format v4), so a
//! failure is seen without reading the log.
//!
//! Embed: a short human part on top, then one `text` code block an agent copies whole (error,
//! message, where, context, seen, traceback tail). [`WebhookLayer`] builds and redacts the
//! payload on the logging thread and hands it to a worker over a bounded channel: a logging
//! call never waits on the network nor on a lock held during a post. Dedupe, rate cap, 429
//! handling and the dead-webhook switch are described on [`Options`].
//!
//! Reserved event fields stand in for an exception: `kind` (the title becomes
//! `kind: <first line of error>`), `error`, `trace` (its tail is kept), `location`
//! (`file:line`, replaces the call site) and `function`. Every other field is a `name=value`
//! context pair. The panic hook in [`crate::log`] fills them.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{Local, SecondsFormat, Utc};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

use crate::redact::SharedRedactor;

/// Payload format version, shown in every footer.
pub const VERSION: &str = "4";
/// The production worker thread; events it logs itself are never reported (no feedback loop).
pub const WORKER_THREAD: &str = "error-webhook";

const TITLE_MAX: usize = 256;
const DESCRIPTION_MAX: usize = 4096;
const USERNAME_MAX: usize = 80;
const HUMAN_MESSAGE_MAX: usize = 300;
const AGENT_MESSAGE_MAX: usize = 500;
const LINE_MAX: usize = 300;
const FENCE_OPEN: &str = "```text\n";
const FENCE_CLOSE: &str = "\n```";
const RED: u32 = 0xE74C3C;
/// utility v4 `COLOR_CRITICAL`: an unhandled failure; here a panic (`kind = "panic"`).
const DARK_RED: u32 = 0x8B0000;
/// The `kind` the panic hook ([`crate::log`]) sets: Rust's unhandled exception.
const PANIC_KIND: &str = "panic";
/// Local time in the 🕒 line and `seen: (local ..)`, utility's `discord_card.stamp`.
const LOCAL_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
const QUEUE_MAX: usize = 100;
/// Fingerprints kept for dedupe before the expired ones are pruned.
const SEEN_MAX: usize = 500;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_429_RETRIES: u32 = 3;
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Posting pauses this long after a report was lost to 429s.
const PAUSE: Duration = Duration::from_secs(60);
/// Webhook deleted or token revoked: no retry can help.
const DEAD_STATUSES: [u16; 3] = [401, 403, 404];
const POST_TIMEOUT: Duration = Duration::from_secs(5);
const USER_AGENT: &str = "DiscordBot (error_webhook, 4)";
/// Subdir of the shared dir ([`Options::shared_dir`]) holding one claim file per error.
pub const SHARED_SUBDIR: &str = "error-webhook";
/// Word pairs that mark a provider quota answer (owner 2026-11-19): both words of a pair in
/// the record's text, any case, and the report is not posted. Running out of credits or into a
/// session limit is an account state the bot already shows on its card, not a bug.
const QUOTA_PAIRS: [(&str, &str); 2] = [("out of", "credit"), ("session", "limit")];

/// Sends one JSON body to the webhook. `Ok((status, wait))`: the HTTP status and how long to
/// wait before the next post (429: `retry_after`; 2xx with an empty bucket:
/// `X-RateLimit-Reset-After`). `Err`: no answer (connect error, timeout).
pub trait Transport: Send + Sync + 'static {
    fn post(
        &self,
        url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Duration), String>> + Send;
}

/// The production [`Transport`]: reqwest, 5 s timeout.
pub struct ReqwestTransport(reqwest::Client);

impl ReqwestTransport {
    pub fn new() -> io::Result<Self> {
        reqwest::Client::builder()
            .timeout(POST_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map(Self)
            .map_err(io::Error::other)
    }
}

impl Transport for ReqwestTransport {
    fn post(
        &self,
        url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Duration), String>> + Send {
        let request = self
            .0
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
        async move {
            // without_url: the webhook URL is a credential.
            let response = request
                .send()
                .await
                .map_err(|err| err.without_url().to_string())?;
            let status = response.status();
            if status.is_success() {
                let header = |name: &str| {
                    let value = response.headers().get(name)?;
                    value.to_str().ok().map(str::trim)
                };
                let wait = match header("X-RateLimit-Remaining") {
                    // Bucket empty: the next post would get a 429.
                    Some("0") => header("X-RateLimit-Reset-After")
                        .map_or(0.0, |value| value.parse().unwrap_or(1.0)),
                    _ => 0.0,
                };
                return Ok((status.as_u16(), seconds(wait)));
            }
            let mut wait = 1.0;
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && let Ok(body) = response.json::<Value>().await
            {
                wait = body
                    .get("retry_after")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0);
            }
            Ok((status.as_u16(), seconds(wait)))
        }
    }
}

/// One reporter's settings. `url` is a credential: never log it.
#[derive(Clone)]
pub struct Options {
    pub url: String,
    /// The webhook username, and "Debug this error in {app} {version}".
    pub app: String,
    pub version: String,
    /// Runs on every event text before the payload cuts it, then on every payload string;
    /// the URL becomes `[webhook-url]` first.
    pub redactor: SharedRedactor,
    /// The same fingerprint inside this window is counted, not posted.
    pub dedupe: Duration,
    /// Reports per rolling minute; the rest are dropped and counted.
    pub per_minute: usize,
    /// In [0, 1): spreads the 429 retries of apps sharing one webhook.
    pub jitter: fn() -> f64,
    /// A dir every process of one install shares (the logs dir): the same error text posted by
    /// any of them inside `dedupe` is posted once ([`claim`]). `None`: per-process dedupe only.
    pub shared_dir: Option<PathBuf>,
}

impl Options {
    /// The defaults: dedupe 600 s, 10 reports a minute, random jitter.
    pub fn new(url: &str, app: &str) -> Self {
        Self {
            url: url.to_owned(),
            app: app.to_owned(),
            version: String::new(),
            redactor: SharedRedactor::default(),
            dedupe: Duration::from_secs(600),
            per_minute: 10,
            jitter: random_unit,
            shared_dir: None,
        }
    }
}

/// The tracing layer: reports ERROR events, ignores the rest. Clones share one reporter.
#[derive(Clone)]
pub struct WebhookLayer(Arc<Emitter>);

/// The logging side. Only `emit` takes `state`; the worker never does.
struct Emitter {
    options: Options,
    host: String,
    state: Mutex<EmitState>,
    shared: Arc<Shared>,
    queue: mpsc::Sender<(Vec<u8>, u64)>,
}

#[derive(Default)]
struct EmitState {
    /// Fingerprint: (last report sent, repeats swallowed since).
    seen: HashMap<String, (Instant, u64)>,
    sent_at: VecDeque<Instant>,
    /// Reports dropped by the rate cap or a full queue since the last report.
    dropped: u64,
    /// `Shared::lost` at the last report: losses a report already carried.
    lost_seen: u64,
}

/// What both sides touch; no lock here is held across a post.
#[derive(Default)]
struct Shared {
    dead: AtomicBool,
    /// Reports the worker could not deliver, plus the drops they carried.
    lost: AtomicU64,
    /// Reports queued or in delivery; a flush waits for zero.
    pending: Mutex<usize>,
    idle: Condvar,
    idle_async: Notify,
}

impl Shared {
    fn pending(&self) -> MutexGuard<'_, usize> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self) {
        *self.pending() += 1;
    }

    fn end(&self) {
        let mut pending = self.pending();
        *pending = pending.saturating_sub(1);
        if *pending == 0 {
            self.idle.notify_all();
            self.idle_async.notify_waiters();
        }
    }
}

/// A reporter whose worker is a task on the current tokio runtime (panics outside one).
pub fn spawn<T: Transport>(options: Options, transport: T) -> WebhookLayer {
    let (layer, worker) = WebhookLayer::with_worker(options, transport);
    tokio::spawn(worker);
    layer
}

/// The production reporter: reqwest, worker on its own thread and runtime, so it reports
/// before the bot's runtime starts and after it stops. A blank `url` turns reporting off.
pub fn install(
    url: &str,
    app: &str,
    version: &str,
    redactor: SharedRedactor,
    shared_dir: Option<&Path>,
) -> io::Result<Option<WebhookLayer>> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(None);
    }
    let transport = ReqwestTransport::new()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let options = Options {
        version: version.to_owned(),
        redactor,
        shared_dir: shared_dir.map(|dir| dir.join(SHARED_SUBDIR)),
        ..Options::new(url, app)
    };
    let (layer, worker) = WebhookLayer::with_worker(options, transport);
    std::thread::Builder::new()
        .name(WORKER_THREAD.into())
        .spawn(move || runtime.block_on(worker))?;
    Ok(Some(layer))
}

impl WebhookLayer {
    fn with_worker<T: Transport>(
        options: Options,
        transport: T,
    ) -> (Self, impl Future<Output = ()> + Send + 'static) {
        let (queue, receiver) = mpsc::channel(QUEUE_MAX);
        let shared = Arc::new(Shared::default());
        let worker = Worker {
            transport,
            url: options.url.clone(),
            redactor: options.redactor.clone(),
            jitter: options.jitter,
            shared: shared.clone(),
            paused_until: None,
        };
        let emitter = Emitter {
            options,
            host: host_name(),
            state: Mutex::default(),
            shared,
            queue,
        };
        (Self(Arc::new(emitter)), worker.run(receiver))
    }

    /// The webhook URL, for [`crate::log::child_env`] to hand to child processes. A credential:
    /// never log it.
    pub(crate) fn url(&self) -> &str {
        &self.0.options.url
    }

    /// Waits until every queued report was posted or given up; `false` on timeout.
    pub async fn flush(&self, timeout: Duration) -> bool {
        let shared = &self.0.shared;
        let deadline = Instant::now() + timeout;
        loop {
            let mut idle = pin!(shared.idle_async.notified());
            // Registered before the check, so a wakeup between the two is not missed.
            idle.as_mut().enable();
            if *shared.pending() == 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, idle).await.is_err() {
                return *shared.pending() == 0;
            }
        }
    }

    /// [`flush`](Self::flush) for a thread outside any runtime (the log guard's drop).
    pub fn flush_blocking(&self, timeout: Duration) -> bool {
        let shared = &self.0.shared;
        let (pending, _) = shared
            .idle
            .wait_timeout_while(shared.pending(), timeout, |pending| *pending > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *pending == 0
    }
}

impl<S: Subscriber> Layer<S> for WebhookLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let error = *event.metadata().level() == tracing::Level::ERROR;
        if error && std::thread::current().name() != Some(WORKER_THREAD) {
            self.0.emit(event);
        }
    }
}

impl Emitter {
    fn emit(&self, event: &Event<'_>) {
        if self.shared.dead.load(Ordering::SeqCst) {
            return;
        }
        let mut record = Record::new(event);
        record.redact(|text| self.redact(text));
        if is_quota(&record.text()) {
            return;
        }
        let fingerprint = record.fingerprint();
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(seen) = state.seen.get_mut(&fingerprint)
            && now - seen.0 < self.options.dedupe
        {
            seen.1 += 1;
            return;
        }
        while state
            .sent_at
            .front()
            .is_some_and(|sent| now - *sent >= RATE_WINDOW)
        {
            state.sent_at.pop_front();
        }
        if state.sent_at.len() >= self.options.per_minute {
            state.dropped += 1;
            return;
        }
        if let Some(dir) = &self.options.shared_dir
            && !claim(dir, &record.text_key(&fingerprint), self.options.dedupe)
        {
            // Another process (or this one, earlier) posted this error text inside the window.
            if let Some(seen) = state.seen.get_mut(&fingerprint) {
                seen.1 += 1;
            }
            return;
        }
        let lost = self.shared.lost.load(Ordering::SeqCst);
        if state.seen.len() > SEEN_MAX {
            let dedupe = self.options.dedupe;
            state.seen.retain(|_, (sent, _)| now - *sent < dedupe);
        }
        let dropped = state.dropped + lost.saturating_sub(state.lost_seen);
        let repeated = state.seen.get(&fingerprint).map_or(0, |seen| seen.1);
        let report = Report {
            record: &record,
            options: &self.options,
            host: &self.host,
            fingerprint: &fingerprint,
            repeated,
            dropped,
        };
        let mut payload = report.payload();
        redact_strings(&mut payload, &|text| self.redact(text));
        self.shared.begin();
        if self
            .queue
            .try_send((payload.to_string().into_bytes(), dropped))
            .is_err()
        {
            self.shared.end();
            state.dropped += 1;
            return;
        }
        state.seen.insert(fingerprint, (now, 0));
        state.sent_at.push_back(now);
        state.dropped = 0;
        state.lost_seen = lost;
    }

    fn redact(&self, text: &str) -> String {
        redact(&self.options.url, &self.options.redactor, text)
    }
}

struct Worker<T> {
    transport: T,
    url: String,
    redactor: SharedRedactor,
    jitter: fn() -> f64,
    shared: Arc<Shared>,
    /// Set when a report was lost to 429s; only the worker reads it.
    paused_until: Option<Instant>,
}

impl<T: Transport> Worker<T> {
    /// Ends when every [`WebhookLayer`] clone is gone.
    async fn run(mut self, mut queue: mpsc::Receiver<(Vec<u8>, u64)>) {
        while let Some((body, carried)) = queue.recv().await {
            if !self.shared.dead.load(Ordering::SeqCst) {
                let paused = self
                    .paused_until
                    .is_some_and(|until| Instant::now() < until);
                if paused || !self.deliver(body).await {
                    // The next report carries this one, and the drops it carried.
                    self.shared.lost.fetch_add(1 + carried, Ordering::SeqCst);
                }
            }
            self.shared.end();
        }
    }

    /// Posts one body; true when Discord took it.
    async fn deliver(&mut self, body: Vec<u8>) -> bool {
        for _ in 0..=MAX_429_RETRIES {
            let (status, wait) = match self.transport.post(&self.url, body.clone()).await {
                Ok(answer) => answer,
                Err(err) => {
                    let err = redact(&self.url, &self.redactor, &err);
                    tracing::warn!("error_webhook: post failed: {err}");
                    return false;
                }
            };
            let wait = wait.min(MAX_WAIT);
            if status == 429 {
                // Apps sharing the webhook get the same retry_after: jitter spreads them.
                let jittered = wait.as_secs_f64() * (1.0 + (self.jitter)());
                tokio::time::sleep(Duration::try_from_secs_f64(jittered).unwrap_or(wait)).await;
                continue;
            }
            if !wait.is_zero() {
                // Bucket empty: wait out the reset before the next post.
                tokio::time::sleep(wait).await;
            }
            if (200..300).contains(&status) {
                return true;
            }
            if DEAD_STATUSES.contains(&status) {
                self.shared.dead.store(true, Ordering::SeqCst);
                tracing::warn!(
                    "error_webhook: Discord answered HTTP {status}; reporting off until restart"
                );
            } else {
                tracing::warn!("error_webhook: Discord answered HTTP {status}");
            }
            return false;
        }
        self.paused_until = Some(Instant::now() + PAUSE);
        tracing::warn!(
            "error_webhook: gave up after {MAX_429_RETRIES} rate-limit retries; pausing {} s",
            PAUSE.as_secs()
        );
        false
    }
}

/// An ERROR event's fields with the reserved names pulled out, and where it happened.
struct Record {
    message: String,
    kind: Option<String>,
    error: Option<String>,
    trace: Option<String>,
    /// Every non-reserved field, plus `error`, as (name, `name=value`) in field order.
    context: Vec<(String, String)>,
    level: String,
    target: String,
    path: String,
    line: String,
    function: String,
    thread: String,
}

impl Record {
    fn new(event: &Event<'_>) -> Self {
        let meta = event.metadata();
        let mut record = Self {
            message: String::new(),
            kind: None,
            error: None,
            trace: None,
            context: Vec::new(),
            level: meta.level().to_string(),
            target: meta.target().to_owned(),
            path: meta.file().unwrap_or("?").to_owned(),
            line: meta
                .line()
                .map_or_else(|| "?".to_owned(), |line| line.to_string()),
            // tracing records no function name; the module is the closest.
            function: meta.module_path().unwrap_or(meta.target()).to_owned(),
            thread: std::thread::current().name().unwrap_or("?").to_owned(),
        };
        event.record(&mut record);
        record
    }

    fn set(&mut self, name: &str, value: String) {
        match name {
            "message" => self.message = value,
            "kind" => self.kind = Some(value),
            "trace" => self.trace = Some(value),
            "function" => self.function = value,
            "location" => match value.rsplit_once(':') {
                Some((path, line)) if line.parse::<u32>().is_ok() => {
                    (self.path, self.line) = (path.to_owned(), line.to_owned());
                }
                _ => (self.path, self.line) = (value, "?".to_owned()),
            },
            // `log` crate records bridged by tracing-log carry their call site as fields.
            "log.target" => self.target = value,
            "log.module_path" => self.function = value,
            "log.file" => self.path = value,
            "log.line" => self.line = value,
            _ => {
                if name == "error" {
                    self.error = Some(value.clone());
                }
                self.context
                    .push((name.to_owned(), format!("{name}={value}")));
            }
        }
    }

    /// Before any cut: a secret cut in half no longer matches its known value. Pairs are
    /// redacted whole, so `GITHUB_TOKEN=value` matches the env-assignment pattern (fixed
    /// name list, `redact.rs` `ENV_ASSIGN`).
    fn redact(&mut self, redact: impl Fn(&str) -> String) {
        let texts = [
            &mut self.message,
            &mut self.target,
            &mut self.path,
            &mut self.function,
            &mut self.thread,
        ];
        let optional = [&mut self.kind, &mut self.error, &mut self.trace];
        let pairs = self.context.iter_mut().map(|(_, pair)| pair);
        for text in texts
            .into_iter()
            .chain(optional.into_iter().flatten())
            .chain(pairs)
        {
            *text = redact(text);
        }
    }

    /// Context pairs; `error` is left out when `kind` puts it in the title.
    fn pairs(&self) -> Vec<String> {
        self.context
            .iter()
            .filter(|(name, _)| self.kind.is_none() || name != "error")
            .map(|(_, pair)| unfence(pair))
            .collect()
    }

    fn title(&self) -> String {
        let title = match &self.kind {
            Some(kind) => match first_line(self.error.as_deref().unwrap_or("")) {
                "" => kind.clone(),
                error => format!("{kind}: {error}"),
            },
            None => format!("{}: {}", self.level, first_line(&self.message)),
        };
        unfence(&title)
    }

    /// 10 hex chars of FNV-1a over kind, path, function and line: stable across builds and
    /// toolchains (std's hasher is not), so the owner can match reports over restarts.
    fn fingerprint(&self) -> String {
        let kind = self.kind.as_deref().unwrap_or(&self.level);
        let text = format!("{kind}|{}|{}|{}", self.path, self.function, self.line);
        let hash = fnv1a(text.as_bytes());
        format!("{hash:016x}")[..10].to_owned()
    }

    /// Title, message and context pairs: what the quota filter reads and the shared key hashes.
    fn text(&self) -> String {
        let mut text = format!("{}\n{}", self.title(), self.message);
        for (_, pair) in &self.context {
            text.push('\n');
            text.push_str(pair);
        }
        text
    }

    /// The cross-process dedupe key: the call site's fp plus the error text with digits folded
    /// (`resets 20:50`, ports and counts do not make a new error).
    fn text_key(&self, fingerprint: &str) -> String {
        let folded: String = self
            .text()
            .chars()
            .map(|c| if c.is_ascii_digit() { '#' } else { c })
            .collect();
        format!("{fingerprint}-{:016x}", fnv1a(folded.as_bytes()))
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A provider quota answer (credits ran out, session limit hit): never posted ([`QUOTA_PAIRS`]).
pub fn is_quota(text: &str) -> bool {
    let lower = text.to_lowercase();
    QUOTA_PAIRS
        .iter()
        .any(|(a, b)| lower.contains(a) && lower.contains(b))
}

/// Claims `key` in `dir` for `window`: `true` = post it (no claim, or the last one is older
/// than `window`), `false` = some process posted it inside `window`. A claim is an empty file
/// named `key`, its mtime the post time; expired files are pruned on each claim. Any file
/// error posts (fail open: a broken dir must not hide errors). Runs on the logging thread and
/// must not log.
pub fn claim(dir: &Path, key: &str, window: Duration) -> bool {
    let now = std::time::SystemTime::now();
    let fresh = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok() // silent-ok: no claim file or no mtime means not claimed; claim runs inside the logger
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age < window)
    };
    if std::fs::create_dir_all(dir).is_err() {
        return true;
    }
    let path = dir.join(key);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if fresh(&path) {
                return false;
            }
            // Expired: renew the mtime and post.
            // silent-ok: a failed renew only allows one more post; claim runs inside the logger
            let renewed = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(now));
            drop(renewed);
        }
        Err(_) => return true, // silent-ok: fail open, the error is posted; claim runs inside the logger
    }
    // silent-ok: an unreadable dir skips this prune, the next claim retries; claim runs inside the logger
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for entry in entries {
        if entry.path() != path && !fresh(&entry.path()) {
            let _ = std::fs::remove_file(entry.path()); // silent-ok: a stale claim left behind is pruned next time; claim runs inside the logger
        }
    }
    true
}

impl Visit for Record {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.set(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.set(field.name(), format!("{value:?}"));
    }
}

/// Everything one embed is built from.
struct Report<'a> {
    record: &'a Record,
    options: &'a Options,
    host: &'a str,
    fingerprint: &'a str,
    repeated: u64,
    dropped: u64,
}

impl Report<'_> {
    fn payload(&self) -> Value {
        let Self {
            record,
            options,
            fingerprint,
            ..
        } = self;
        let message = unfence(&record.message);
        let title = record.title();
        let pairs = record.pairs();
        let rel = rel_path(&record.path);
        let (line, function) = (&record.line, &record.function);
        let instant = Utc::now();
        let now = instant.to_rfc3339_opts(SecondsFormat::Micros, false);
        let local = instant.with_timezone(&Local).format(LOCAL_FORMAT);

        let mut human = vec![
            cut(&message, HUMAN_MESSAGE_MAX),
            format!("📍 `{}:{line}` in {function}", short_path(&rel)),
            format!("🕒 `{local}`"),
        ];
        if !pairs.is_empty() {
            human.push(cut(&format!("🔖 {}", pairs.join(" · ")), LINE_MAX));
        }
        if self.repeated > 0 {
            human.push(format!(
                "⚠ Same error repeated {} more time(s) since the last report.",
                self.repeated
            ));
        }
        if self.dropped > 0 {
            human.push(format!(
                "⚠ {} report(s) dropped by rate limits before this one.",
                self.dropped
            ));
        }

        let debug = format!("Debug this error in {} {}", options.app, options.version);
        let mut agent = vec![
            format!("{}. Find the root cause before fixing.", debug.trim_end()),
            cut(&format!("error: {title}"), LINE_MAX),
            format!("message: {}", cut(&message, AGENT_MESSAGE_MAX)),
            cut(
                &format!(
                    "where: {rel}:{line} in {function} (logger {}, thread {})",
                    record.target, record.thread
                ),
                LINE_MAX,
            ),
        ];
        if !pairs.is_empty() {
            agent.push(cut(&format!("context: {}", pairs.join(" ")), LINE_MAX));
        }
        let mut seen = format!(
            "seen: {now} (local {local}), host {}, {} {}, pid {}, fp {fingerprint}",
            self.host,
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::process::id()
        );
        if self.repeated > 0 {
            seen += &format!(", repeated {} more", self.repeated);
        }
        agent.push(seen);

        let mut description = format!("{}\n{FENCE_OPEN}{}", human.join("\n"), agent.join("\n"));
        if let Some(trace) = record.trace.as_deref().filter(|trace| !trace.is_empty()) {
            description += "\ntraceback (tail):\n";
            let used = description.chars().count() + FENCE_CLOSE.chars().count();
            let room = DESCRIPTION_MAX.saturating_sub(used);
            description += &cut_head(unfence(trace).trim_end(), room);
        }
        description += FENCE_CLOSE;
        let color = if record.kind.as_deref() == Some(PANIC_KIND) {
            DARK_RED
        } else {
            RED
        };

        json!({
            "username": cut(&options.app, USERNAME_MAX),
            "allowed_mentions": {"parse": []},
            "embeds": [{
                "title": cut(&title, TITLE_MAX),
                "description": description,
                "color": color,
                "timestamp": now,
                "footer": {"text": format!("fp {fingerprint} · error_webhook v{VERSION}")},
            }],
        })
    }
}

/// The URL first (it may not be a known secret yet), then the redactor.
fn redact(url: &str, redactor: &SharedRedactor, text: &str) -> String {
    if url.is_empty() {
        return redactor.redact(text);
    }
    redactor.redact(&text.replace(url, "[webhook-url]"))
}

fn redact_strings(value: &mut Value, redact: &impl Fn(&str) -> String) {
    match value {
        Value::String(text) => *text = redact(text),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| redact_strings(item, redact)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| redact_strings(item, redact)),
        _ => {}
    }
}

/// A triple backtick in the text would close the agent block early.
fn unfence(text: &str) -> String {
    text.replace("```", "'''")
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// At most `limit` chars, the head kept.
fn cut(text: &str, limit: usize) -> String {
    crate::text::clip_fit(text, limit)
}

/// At most `limit` chars, the tail kept: a traceback's last lines name the failure.
fn cut_head(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    if limit == 0 {
        return String::new();
    }
    let mut out = String::from("…");
    out.extend(text.chars().skip(count - (limit - 1)));
    out
}

/// Relative to the working directory when inside it, else as recorded; `/` separators.
fn rel_path(path: &str) -> String {
    let cwd = std::env::current_dir().ok(); // silent-ok: cwd unknown means the path stays as recorded (the documented fallback); the webhook formatter must not log
    let rel = cwd
        .as_deref()
        .and_then(|cwd| Path::new(path).strip_prefix(cwd).ok());
    rel.map_or_else(|| path.to_owned(), |rel| rel.to_string_lossy().into_owned())
        .replace('\\', "/")
}

/// The last two parts: enough to tell the file at a glance.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

/// The machine name: the `seen:` line here, the bot dashboard title; "?" when the environment
/// has none.
pub fn host_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "?".to_owned())
}

/// A wait in seconds from Discord: negative, NaN or zero is none; capped at 30 s.
fn seconds(value: f64) -> Duration {
    if value > 0.0 {
        Duration::from_secs_f64(value.min(MAX_WAIT.as_secs_f64()))
    } else {
        Duration::ZERO
    }
}

/// A random float in [0, 1) without a rand dependency: `RandomState` keys are random per
/// thread and change on every `new()`.
fn random_unit() -> f64 {
    let bits = RandomState::new().hash_one(()) >> 11;
    bits as f64 / (1u64 << 53) as f64
}
