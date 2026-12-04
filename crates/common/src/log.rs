//! Logging: one rotating log file, a console echo and the error webhook, every entry redacted.
//!
//! - File: `<logs_dir>/saengharness.log`; on a new day or at [`MAX_BYTES`] it moves to
//!   `saengharness.log.<YYYY-MM-DD>` (then `.<date>.1`, `.2`, ... the same day), and archives older
//!   than [`KEEP_DAYS`] are deleted ([`prune`]; owner 2026-11-05).
//! - Entry: `[2026-10-20 12:34:56,789] [WARNING] message name=value`, standard level names, LF
//!   endings, UTF-8. A `trace` field goes on the lines after its entry, like a traceback.
//! - Levels: [`APP_TARGETS`] at the chosen level; every other target (serenity, reqwest, ...)
//!   reaches the file at WARNING at most and never the console (the `discord` logger rule).
//! - Console: the same entries on stdout, only when stdout is a terminal.
//! - Every entry passes the [`SharedRedactor`] whole before it is written.
//! - Panics: [`install_panic_hook`] logs each as an ERROR, `Unhandled exception in thread
//!   <name>`, with its short backtrace, most recent call last.
//!
//! Init order in `main`: settings inside [`capture`], `redact::global().replace(..)`,
//! `error_webhook::install(..)`, [`init`], [`replay`]. Keep the [`LogGuard`] until the tokio
//! runtime has shut down: its drop waits for the error reports still queued.
//! - Reading it back: [`read`] (`saengharness diag log`).
//! - Tool subprocesses (`saengharness hook|mcp|ctx`, children of a backend CLI): [`init_tool`]
//!   appends to the same file, found through env [`LOGS_DIR_ENV`] ([`child_env`]); file only,
//!   no console (stdout is their protocol), never rotates (the bot does). Its ERRORs post to the
//!   bot's error webhook, whose URL rides in env [`WEBHOOK_ENV`].

pub mod origin;
pub mod read;

use std::backtrace::Backtrace;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Days, Local, NaiveDate};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;

use crate::error_webhook::WebhookLayer;
use crate::redact::SharedRedactor;
use origin::{Origin, Source};

/// The log file's name in the logs dir; its archives add `.<YYYY-MM-DD>[.<n>]`.
pub const LOG_FILE: &str = "saengharness.log";
/// The file rolls over before an entry would take it to this size.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Days of archives kept, today included; older ones are deleted.
pub const KEEP_DAYS: u64 = 3;

/// A `saengharness.log.<suffix>` file the logger made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Archive {
    /// `.<n>`: the size-only rotation before 2026-11-05; higher = older.
    Numbered(std::cmp::Reverse<u32>),
    /// `.<date>` (part 0) or `.<date>.<part>`.
    Dated(NaiveDate, u32),
}

impl Archive {
    /// The archive `name` is, beside `base` (`saengharness.log`); `None` for any other file.
    pub(crate) fn parse(base: &str, name: &str) -> Option<Self> {
        let suffix = name.strip_prefix(base)?.strip_prefix('.')?;
        let number = suffix.parse::<u32>().ok(); // silent-ok: a non-number suffix is not a numbered archive; tried as dated next
        if let Some(n) = number {
            return Some(Self::Numbered(std::cmp::Reverse(n)));
        }
        let (date, part) = match suffix.split_once('.') {
            Some((date, part)) => (date, part.parse().ok()?), // silent-ok: a bad part means not an archive (None)
            None => (suffix, 0),
        };
        let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?; // silent-ok: a non-date suffix means not an archive (None)
        Some(Self::Dated(date, part))
    }
}

/// Deletes the archives in `dir` from before the last [`KEEP_DAYS`] days ending `today`: a dated
/// one by its name, a numbered one by its mtime. Returns how many went. Best-effort, silent: it
/// runs inside the log sink.
pub fn prune(dir: &Path, today: NaiveDate) -> usize {
    let Some(first_kept) = today.checked_sub_days(Days::new(KEEP_DAYS - 1)) else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let day = match Archive::parse(LOG_FILE, &name.to_string_lossy()) {
            Some(Archive::Dated(day, _)) => Some(day),
            Some(Archive::Numbered(_)) => modified_day(&entry.path()),
            None => None,
        };
        if day.is_some_and(|day| day < first_kept) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Local date of `path`'s mtime.
fn modified_day(path: &Path) -> Option<NaiveDate> {
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?; // silent-ok: runs inside the log sink, logging here would recurse; no date = file kept
    Some(DateTime::<Local>::from(modified).date_naive())
}
/// Targets logged at the chosen level: this workspace's crates.
pub const APP_TARGETS: [&str; 5] = ["saengharness", "common", "bot", "memory", "harness"];
/// Env naming the logs dir for tool subprocesses; the bot passes it to backend CLIs.
pub const LOGS_DIR_ENV: &str = "SAENGHARNESS_LOGS_DIR";
/// Env naming the app level for tool subprocesses ([`parse_level`] text); the bot passes it with
/// [`LOGS_DIR_ENV`].
pub const LEVEL_ENV: &str = "SAENGHARNESS_LOG_LEVEL";
/// Env holding the error webhook URL for tool subprocesses; the bot passes it with
/// [`LOGS_DIR_ENV`] when its own webhook is on. A credential: the name ends in `WEBHOOK`, so
/// [`crate::redact`] masks its value.
pub const WEBHOOK_ENV: &str = "SAENGHARNESS_LOG_WEBHOOK";
/// The logs dir and level [`init`] opened, for [`child_env`].
static LOGS_DIR: OnceLock<(PathBuf, Level)> = OnceLock::new();
/// The webhook URL [`init`] was given, for [`child_env`].
static WEBHOOK_URL: OnceLock<String> = OnceLock::new();

/// `[saengharness] log_level` text: `debug`, `info`, `warn`/`warning`, `error` (any case, trimmed);
/// anything else is `None`.
pub fn parse_level(text: &str) -> Option<Level> {
    match text.trim().to_ascii_lowercase().as_str() {
        "debug" => Some(Level::DEBUG),
        "info" => Some(Level::INFO),
        "warn" | "warning" => Some(Level::WARN),
        "error" => Some(Level::ERROR),
        _ => None,
    }
}
/// How long dropping the [`LogGuard`] waits for queued error reports.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

/// Returned by [`init`] and [`subscriber`]. Dropping it waits up to 3 s for the error reports
/// still queued; drop it outside any tokio runtime that runs the webhook's worker.
#[must_use = "dropping the guard flushes the error webhook"]
pub struct LogGuard(Option<WebhookLayer>);

impl Drop for LogGuard {
    fn drop(&mut self) {
        if let Some(webhook) = &self.0 {
            webhook.flush_blocking(FLUSH_TIMEOUT);
        }
    }
}

/// The subscriber [`init`] installs, for a test to scope with `tracing::subscriber::with_default`.
/// Creates `logs_dir` and opens the log file now, so a bad dir fails here, not on the first entry.
pub fn subscriber(
    logs_dir: &Path,
    level: Level,
    redactor: SharedRedactor,
    webhook: Option<WebhookLayer>,
) -> io::Result<(impl Subscriber + Send + Sync + 'static, LogGuard)> {
    build(
        logs_dir,
        level,
        redactor,
        webhook,
        io::stdout().is_terminal(),
        true,
        Source::Bot,
    )
}

fn build(
    logs_dir: &Path,
    level: Level,
    redactor: SharedRedactor,
    webhook: Option<WebhookLayer>,
    console: bool,
    rotates: bool,
    source: Source,
) -> io::Result<(impl Subscriber + Send + Sync + 'static, LogGuard)> {
    fs::create_dir_all(logs_dir)?;
    let mut file = RotatingFile::open(logs_dir.join(LOG_FILE))?;
    file.rotates = rotates;
    if rotates {
        prune(logs_dir, Local::now().date_naive());
    }
    let targets = |libraries: LevelFilter| {
        Targets::new()
            .with_targets(APP_TARGETS.map(|target| (target, level)))
            .with_default(libraries)
    };
    let libraries = LevelFilter::from_level(level).min(LevelFilter::WARN);
    let console = console.then(|| {
        LineLayer::new(Sink::Stdout, redactor.clone(), source)
            .with_filter(targets(LevelFilter::OFF))
    });
    let file = LineLayer::new(Sink::File(Mutex::new(file)), redactor, source);
    let guard = LogGuard(webhook.clone());
    let subscriber = tracing_subscriber::registry()
        .with(file.with_filter(targets(libraries)))
        .with(console)
        .with(webhook.map(|webhook| webhook.with_filter(LevelFilter::ERROR)));
    Ok((subscriber, guard))
}

/// Installs the global subscriber (`log` crate records included) and the panic hook. Call once,
/// early in `main`; a second call fails.
pub fn init(
    logs_dir: &Path,
    level: Level,
    redactor: SharedRedactor,
    webhook: Option<WebhookLayer>,
) -> io::Result<LogGuard> {
    let url = webhook.as_ref().map(|webhook| webhook.url().to_owned());
    let (subscriber, guard) = subscriber(logs_dir, level, redactor, webhook)?;
    subscriber.try_init().map_err(io::Error::other)?;
    install_panic_hook();
    let _ = LOGS_DIR.set((logs_dir.to_path_buf(), level)); // silent-ok: OnceLock::set fails only when already set; first value wins
    if let Some(url) = url {
        let _ = WEBHOOK_URL.set(url); // silent-ok: OnceLock::set fails only when already set; first value wins
    }
    Ok(guard)
}

/// `(LOGS_DIR_ENV, dir)` and `(LEVEL_ENV, level)` once [`init`] ran, plus `(WEBHOOK_ENV, url)`
/// when it had a webhook: env for a backend CLI or harness child, whose tool processes then log
/// through [`init_tool`] at the bot's level and report their ERRORs to the same webhook.
pub fn child_env() -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = LOGS_DIR
        .get()
        .map(|(dir, level)| {
            vec![
                (LOGS_DIR_ENV.to_string(), dir.to_string_lossy().into_owned()),
                (LEVEL_ENV.to_string(), level.as_str().to_ascii_lowercase()),
            ]
        })
        .unwrap_or_default(); // silent-ok: Option, not an error: before init there is no log to pass on
    env.extend(
        WEBHOOK_URL
            .get()
            .map(|url| (WEBHOOK_ENV.to_string(), url.clone())),
    );
    env
}

/// [`init`] for a tool subprocess: logs dir from env [`LOGS_DIR_ENV`], level from env
/// [`LEVEL_ENV`] (unset or unknown: INFO), file only, no rotation. ERRORs post to the webhook in
/// env [`WEBHOOK_ENV`] (unset or blank: none) as `app` `version` (`Saengharness harness`, ...); its
/// URL is added to `redactor`. `None` (nothing logged) when the logs dir env is unset or the file
/// won't open.
pub fn init_tool(redactor: SharedRedactor, app: &str, version: &str) -> Option<LogGuard> {
    let dir = std::env::var_os(LOGS_DIR_ENV).filter(|dir| !dir.is_empty())?;
    let level = std::env::var(LEVEL_ENV) // config-ok: child env set by the bot (`child_env`), not a setting
        .ok() // silent-ok: unset means the INFO default
        .and_then(|text| parse_level(&text))
        .unwrap_or(Level::INFO);
    // silent-ok: unset means no webhook (the bot's is off); config-ok: child env set by the bot (`child_env`), not a setting
    let url = std::env::var(WEBHOOK_ENV).unwrap_or_default();
    redactor.add_value(&url);
    let (webhook, failed) = match crate::error_webhook::install(
        &url,
        app,
        version,
        redactor.clone(),
        Some(Path::new(&dir)),
    ) {
        Ok(webhook) => (webhook, None),
        Err(error) => (None, Some(error)),
    };
    let (subscriber, guard) = build(
        Path::new(&dir),
        level,
        redactor,
        webhook,
        false,
        false,
        Source::Tool,
    )
    .ok()?; // silent-ok: init_tool returns None (documented) when the env is unset or the file will not open; the logger is not up, nothing to log to
    subscriber.try_init().ok()?; // silent-ok: init_tool returns None (documented) when a subscriber is already installed; the logger is not up, nothing to log to
    install_panic_hook();
    if let Some(error) = failed {
        tracing::warn!(%error, reason = "errors reach the log file only", "log: tool webhook off");
    }
    Some(guard)
}

/// Runs `f` (the settings load: no logs dir yet) keeping what it logs, `(level, message and
/// fields)`, for [`replay`] once [`init`] ran.
pub fn capture<T>(f: impl FnOnce() -> T) -> (T, Vec<Early>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let out = tracing::subscriber::with_default(
        tracing_subscriber::registry().with(Capture(events.clone())),
        f,
    );
    let early = std::mem::take(&mut *events.lock().unwrap_or_else(PoisonError::into_inner));
    (out, early)
}

/// One [`capture`]d event: level, message and fields, and the call site it was logged at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Early {
    pub level: Level,
    pub text: String,
    /// `<module>@<file>:<line>` ([`Origin::at`]).
    pub at: String,
}

/// Logs each [`capture`]d event again, at its level, under this module's target. The `origin_at`
/// field hands the original call site to [`LineLayer`], so `at=` names where the event was
/// logged, not this function.
pub fn replay(early: Vec<Early>) {
    for Early { level, text, at } in early {
        let at = at.as_str();
        match level {
            Level::ERROR => tracing::error!(origin_at = at, "{text}"),
            Level::WARN => tracing::warn!(origin_at = at, "{text}"),
            Level::INFO => tracing::info!(origin_at = at, "{text}"),
            Level::DEBUG => tracing::debug!(origin_at = at, "{text}"),
            _ => tracing::trace!(origin_at = at, "{text}"),
        }
    }
}

/// Keeps each event's message and fields for [`capture`]; a `trace` field is dropped.
struct Capture(Arc<Mutex<Vec<Early>>>);

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut line = Line::default();
        event.record(&mut line);
        let meta = event.metadata();
        // A replayed event (nested capture) keeps the site it carries.
        let at = line.origin_at.take().unwrap_or_else(|| {
            Origin {
                source: Source::Bot,
                module: meta.module_path(),
                file: meta.file().unwrap_or("?"),
                line: meta.line().unwrap_or(0),
                thread: None,
            }
            .at()
        });
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Early {
                level: *meta.level(),
                text: line.message + &line.fields,
                at,
            });
    }
}

/// Logs every panic as an ERROR, then runs the hook set before it (std's prints the panic to
/// stderr). Installs once per process, however often it is called.
pub fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            log_panic(info);
            previous(info);
        }));
    });
}

/// The thread panic hook entry; `location` and `function` name the app frame for the
/// error webhook's `📍` line. Nothing here may panic: a panic in the hook aborts the process.
fn log_panic(info: &PanicHookInfo<'_>) {
    let error = info.payload_as_str().unwrap_or("Box<dyn Any>");
    let current = std::thread::current();
    let thread = current.name().unwrap_or("<unnamed>");
    let backtrace = Backtrace::force_capture().to_string();
    let frames = short_frames(&backtrace);
    let app = frames
        .iter()
        .find(|frame| frame.at.is_some_and(is_app_path));
    // `#[track_caller]` already points `unwrap`, `expect` and indexing at their caller; a panic
    // raised inside std or a dependency points at the innermost app frame instead.
    let raised = info.location().map(|at| (at.file(), at.line()));
    let location = match (raised, app.and_then(|frame| frame.at)) {
        (Some((file, _)), Some(at)) if !is_app_path(file) => file_line(at).to_owned(),
        (Some((file, line)), _) => format!("{file}:{line}"),
        (None, at) => at.map_or("?", file_line).to_owned(),
    };
    let function = app.map_or("?", |frame| frame.symbol);
    let mut trace = String::from("stack backtrace (most recent call last):");
    for frame in frames.iter().rev() {
        trace += "\n  ";
        trace += frame.symbol;
        if let Some(at) = frame.at {
            trace += "\n      at ";
            trace += at;
        }
    }
    let at = info
        .location()
        .map_or_else(|| "?".to_owned(), ToString::to_string);
    trace += &format!("\nthread '{thread}' panicked at {at}:\n{error}");
    tracing::error!(
        kind = "panic",
        error,
        location = location.as_str(),
        function,
        trace = trace.as_str(),
        "Unhandled exception in thread {thread}"
    );
}

/// One frame of [`Backtrace`]'s display: its symbol (hash stripped) and `path:line:col`.
struct Frame<'a> {
    symbol: &'a str,
    at: Option<&'a str>,
}

/// The frames std's own short backtrace prints, innermost first: those between
/// `__rust_end_short_backtrace` (this hook and the panic machinery sit above it) and
/// `__rust_begin_short_backtrace` (thread or `main` start-up below it).
fn short_frames(backtrace: &str) -> Vec<Frame<'_>> {
    let mut frames: Vec<Frame<'_>> = Vec::new();
    for line in backtrace.lines().map(str::trim) {
        if let Some(at) = line.strip_prefix("at ") {
            if let Some(frame) = frames.last_mut() {
                frame.at = Some(at);
            }
        } else if let Some((index, symbol)) = line.split_once(": ")
            && index.parse::<usize>().is_ok()
        {
            frames.push(Frame { symbol, at: None });
        }
    }
    let marker = |frames: &[Frame<'_>], name: &str| {
        frames.iter().position(|frame| frame.symbol.contains(name))
    };
    let start = marker(&frames, "__rust_end_short_backtrace").map_or(0, |index| index + 1);
    let end = marker(&frames[start..], "__rust_begin_short_backtrace")
        .map_or(frames.len(), |index| start + index);
    frames.truncate(end);
    frames.drain(..start);
    frames
}

/// Code of this workspace: not std (`/rustc/`), not a crates.io or git dependency.
fn is_app_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    !["/rustc/", "/registry/src/", "/git/checkouts/"]
        .iter()
        .any(|dir| path.contains(dir))
}

/// `path:line:col` to `path:line`, the form of the webhook's `location` field.
fn file_line(at: &str) -> &str {
    match at.rsplit_once(':') {
        Some((head, col))
            if col.parse::<u32>().is_ok()
                && head
                    .rsplit_once(':')
                    .is_some_and(|(_, line)| line.parse::<u32>().is_ok()) =>
        {
            head
        }
        _ => at,
    }
}

/// Writes each event as one redacted entry.
struct LineLayer {
    sink: Sink,
    redactor: SharedRedactor,
    source: Source,
}

enum Sink {
    File(Mutex<RotatingFile>),
    Stdout,
}

impl LineLayer {
    fn new(sink: Sink, redactor: SharedRedactor, source: Source) -> Self {
        Self {
            sink,
            redactor,
            source,
        }
    }
}

impl<S: Subscriber> Layer<S> for LineLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut line = Line::default();
        event.record(&mut line);
        let level = match *event.metadata().level() {
            Level::WARN => "WARNING",
            level => level.as_str(),
        };
        let now = Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        let meta = event.metadata();
        let current = std::thread::current();
        let origin = Origin {
            source: self.source,
            module: meta.module_path(),
            file: meta.file().unwrap_or("?"),
            line: meta.line().unwrap_or(0),
            thread: current.name(),
        };
        let stamp = match line.origin_at.take() {
            Some(at) => origin.suffix_at(at),
            None => origin.suffix(),
        };
        let mut entry = format!("[{now}] [{level}] {}{}{stamp}\n", line.message, line.fields);
        if let Some(trace) = line.trace {
            entry += trace.trim_end();
            entry.push('\n');
        }
        let entry = self.redactor.redact(&entry);
        // One write per entry; the lock covers only the write, never formatting or redaction.
        match &self.sink {
            Sink::File(file) => {
                let written = file
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .write(entry.as_bytes());
                if let Err(err) = written {
                    let _ = writeln!(io::stderr(), "log: write failed: {err}"); // silent-ok: stderr is the last-resort channel of the log sink itself; logging here would recurse
                }
            }
            Sink::Stdout => {
                let _ = io::stdout().lock().write_all(entry.as_bytes()); // silent-ok: stderr is the last-resort channel of the log sink itself; logging here would recurse
            }
        }
    }
}

/// An event's message, its other fields as ` name=value`, and its `trace` field.
#[derive(Default)]
struct Line {
    message: String,
    fields: String,
    trace: Option<String>,
    /// Reserved field set by [`replay`]: the call site the event was first logged at.
    origin_at: Option<String>,
}

impl Line {
    fn add(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = value.to_owned(),
            "trace" => self.trace = Some(value.to_owned()),
            "origin_at" => self.origin_at = Some(value.to_owned()),
            // The `log` bridge's call-site fields.
            name if name.starts_with("log.") => {}
            name => self.fields += &format!(" {name}={value}"),
        }
    }
}

impl Visit for Line {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.add(field, &format!("{value:?}"));
    }
}

/// The log file, rolled over daily and at [`MAX_BYTES`].
struct RotatingFile {
    path: PathBuf,
    /// `None` after a rotation; the next write reopens it.
    file: Option<File>,
    size: u64,
    /// Local day the base file's entries belong to (its mtime at open).
    day: NaiveDate,
    /// `false` in tool subprocesses: only the bot rotates, so two processes never race a rename;
    /// the file is reopened per entry instead.
    rotates: bool,
}

impl RotatingFile {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = append(&path)?;
        let size = file.metadata()?.len();
        let day = modified_day(&path).unwrap_or_else(|| Local::now().date_naive());
        Ok(Self {
            path,
            file: Some(file),
            size,
            day,
            rotates: true,
        })
    }

    fn write(&mut self, entry: &[u8]) -> io::Result<()> {
        let len = entry.len() as u64;
        let today = Local::now().date_naive();
        if self.size == 0 {
            self.day = today;
        }
        // Never an empty file; else on a new day or when this entry would reach the cap.
        if self.rotates && self.size > 0 && (self.day != today || self.size + len >= MAX_BYTES) {
            self.rotate(today);
        }
        let file = match self.file.take() {
            Some(file) => file,
            None => {
                let file = append(&self.path)?;
                self.size = file.metadata()?.len();
                file
            }
        };
        self.file.insert(file).write_all(entry)?;
        self.size += len;
        if !self.rotates {
            // Reopened per entry: after the bot rotates, the next entry lands in the new file.
            self.file = None;
        }
        Ok(())
    }

    /// Moves the base aside, then to the first free `.<day>`, `.<day>.1`, ... name, then prunes
    /// old archives. When the base cannot move (another process holds it), nothing changes and
    /// entries keep going to the base file.
    fn rotate(&mut self, today: NaiveDate) {
        self.file = None;
        let staged = self.sibling("rotating");
        if fs::rename(&self.path, &staged).is_err() {
            return;
        }
        let day = self.day;
        self.day = today;
        let target = (0u32..)
            .map(|part| match part {
                0 => self.sibling(day),
                n => self.sibling(format!("{day}.{n}")),
            })
            .find(|path| !path.exists())
            .expect("an unused archive name");
        let _ = fs::rename(&staged, target); // silent-ok: log rotation is best-effort inside the log sink; logging here would recurse
        if let Some(dir) = self.path.parent() {
            prune(dir, today);
        }
    }

    /// `saengharness.log.<suffix>` next to the log file.
    fn sibling(&self, suffix: impl fmt::Display) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(format!(".{suffix}"));
        name.into()
    }
}

fn append(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}
