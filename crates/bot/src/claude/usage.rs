//! claude usage: the shared `oauth/usage` fetch (one cache + 429 back-off per token), the
//! job-label session badge, `turn_token_record`, and the idle-window warmup ping (M3).
//! Doc: `docs/claude-accounts.md`.

pub mod dashboard;

use crate::t;
use common::config::keys;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDateTime, NaiveTime, TimeZone, Utc};
use common::process::{Program, ProgramInputs};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::account::{Accounts, PayloadHook, log_account};

pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CACHE_TTL_S: f64 = 300.0;
pub const BACKOFF_MIN_S: f64 = 300.0;
pub const BACKOFF_MAX_S: f64 = 3600.0;
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// [`ReqwestUsageHttp::deadline`] in production: `HTTP_TIMEOUT` plus slack.
pub const HTTP_DEADLINE: Duration = Duration::from_secs(20);

/// Seconds since an arbitrary start (monotonic in production, faked in tests).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

/// A failed usage fetch. `status` 0 = network error. `stale` = the last good payload for the
/// token (memory, else disk), `stale_at` = epoch seconds it was fetched.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageError {
    pub status: u16,
    pub retry_in: Option<f64>,
    pub stale: Option<Value>,
    pub stale_at: Option<f64>,
}

impl UsageError {
    pub fn rate_limited(&self) -> bool {
        self.status == 429
    }
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            429 => write!(
                f,
                "Usage API HTTP 429 (rate limited, retry in {} s)",
                self.retry_in.unwrap_or(0.0).round_ties_even()
            ),
            0 => write!(f, "Usage API network error"),
            200 => write!(f, "Usage API HTTP 200 (unexpected payload)"),
            s => write!(f, "Usage API HTTP {s}"),
        }
    }
}

impl std::error::Error for UsageError {}

/// One HTTP answer. `status` 0 = the request never got a response.
#[derive(Debug, Clone, Default)]
pub struct HttpReply {
    pub status: u16,
    pub body: Option<Value>,
    pub headers: Vec<(String, String)>,
}

/// Blocking GET, injected so tests never touch the network.
pub trait UsageHttp: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> HttpReply;
}

/// Runs blocking `f` from any thread: on a multi-thread runtime worker it hands the worker off
/// first (`block_in_place`) so IO and timers keep running; elsewhere it calls `f` directly.
pub fn off_worker<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(f),
        _ => f(),
    }
}

/// The real client. The request runs as a task on `rt`; the caller waits on a std channel for
/// at most `deadline` (a std timer, so a runtime that cannot poll IO or timers still lets the
/// caller go: the 2026-10-26 hang). Any thread may call it.
pub struct ReqwestUsageHttp {
    pub client: reqwest::Client,
    pub rt: tokio::runtime::Handle,
    pub deadline: Duration,
}

impl ReqwestUsageHttp {
    /// A fresh client on `rt` with the production [`HTTP_DEADLINE`].
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        Self {
            client: reqwest::Client::new(),
            rt,
            deadline: HTTP_DEADLINE,
        }
    }
}

impl UsageHttp for ReqwestUsageHttp {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> HttpReply {
        let mut req = self.client.get(url).timeout(HTTP_TIMEOUT);
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let fetch = async move {
            let resp = match req.send().await {
                Ok(resp) => resp,
                Err(err) => {
                    tracing::warn!(error = %err, "claude-usage: http failed");
                    return HttpReply::default();
                }
            };
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                // silent-ok: header value that is not ASCII is skipped, headers are informational
                .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string())))
                .collect();
            let body = match resp.bytes().await {
                Ok(b) => serde_json::from_slice(&b)
                    .map_err(|err| {
                        tracing::warn!(status, len = b.len(), error = %err, "claude-usage: http body not json");
                    })
                    .ok(),
                Err(err) => {
                    tracing::warn!(status, error = %err, "claude-usage: http body read failed");
                    None
                }
            };
            HttpReply {
                status,
                body,
                headers,
            }
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let task = self.rt.spawn(async move {
            // silent-ok: the caller gave up at its deadline and dropped the receiver
            let _ = tx.send(fetch.await);
        });
        let started = Instant::now();
        match off_worker(|| rx.recv_timeout(self.deadline)) {
            Ok(reply) => reply,
            Err(err) => {
                task.abort();
                tracing::error!(
                    host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default(),
                    waited_ms = started.elapsed().as_millis() as u64,
                    deadline_ms = self.deadline.as_millis() as u64,
                    reason = %err,
                    hint = "runtime cannot poll IO/timers: see docs/claude-accounts.md hang incident",
                    "claude-usage: http deadline"
                );
                HttpReply::default()
            }
        }
    }
}

/// Per-token fetch state; a fresh one is seeded from the disk cache (`fetched_at` = -inf so
/// the next call still goes to the network).
#[derive(Debug, Clone, PartialEq)]
pub struct FetchState {
    pub data: Option<Value>,
    pub fetched_at: f64,
    pub blocked_until: f64,
    pub failures: u32,
    pub stale_at: Option<f64>,
}

struct Inner {
    conn: Connection,
    states: HashMap<String, FetchState>,
    /// Token keys with an HTTP call in flight (the lock is released over the call).
    in_flight: HashSet<String>,
}

/// Lock waits above this log `claude-usage: lock waited`.
const LOCK_WAIT_WARN: Duration = Duration::from_millis(500);

/// One cache + 429 back-off per TOKEN (= per account), shared by every caller (badge, usage
/// dashboard, warmup, main-account guard, answer-header usage part): the endpoint is rate-limited per account. The last
/// good payload per token is kept in `claude_usage_cache` and handed back as
/// `UsageError::stale`, so a blocked first fetch after a restart still shows numbers.
pub struct UsageFetcher {
    http: Arc<dyn UsageHttp>,
    clock: Clock,
    inner: Mutex<Inner>,
}

pub fn token_key(token: &str) -> String {
    sha1_smol::Sha1::from(token).digest().to_string()[..16].to_string()
}

/// Seconds from a Retry-After header; None when absent, negative or an HTTP date.
pub fn parse_retry_after(value: Option<&str>) -> Option<f64> {
    value?.trim().parse::<f64>().ok().filter(|s| *s >= 0.0)
}

pub fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `UsageFetcher::record_turn`'s per-window rule.
fn window_is_newer(new: &Value, old: Option<&Value>) -> bool {
    let reset_minute = |w: &Value| {
        // silent-ok: no or unparsable reset = unknown window; the match below ranks it oldest
        let at = DateTime::parse_from_rfc3339(w.get("resets_at")?.as_str()?).ok()?;
        Some((at.timestamp_millis() as f64 / 60_000.0).round() as i64)
    };
    let util = |w: &Value| w.get("utilization").and_then(Value::as_f64);
    let Some(old) = old.filter(|o| util(o).is_some()) else {
        return util(new).is_some();
    };
    match (reset_minute(new), reset_minute(old)) {
        (Some(n), Some(o)) if n != o => n > o,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        _ => util(new) > util(old),
    }
}

/// The account's OAuth access token (`.credentials.json` → `claudeAiOauth.accessToken`).
pub fn oauth_token(dir: &str) -> Option<String> {
    // silent-ok: missing credentials file means no token, caller reports no token
    let text = std::fs::read_to_string(Accounts::credentials_path(dir)).ok()?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|err| tracing::warn!(error = %err, reason = "credentials json unparsable", "claude-usage: oauth token unreadable"))
        .ok()?;
    let token = data
        .get("claudeAiOauth")?
        .get("accessToken")?
        .as_str()?
        .trim();
    (!token.is_empty()).then(|| token.to_string())
}

impl UsageFetcher {
    /// `conn` must carry `crate::MIGRATIONS` (the `claude_usage_cache` table).
    pub fn new(http: Arc<dyn UsageHttp>, conn: Connection, clock: Clock) -> Self {
        UsageFetcher {
            http,
            clock,
            inner: Mutex::new(Inner {
                conn,
                states: HashMap::new(),
                in_flight: HashSet::new(),
            }),
        }
    }

    /// Production clock: seconds since the process first asked.
    pub fn monotonic() -> Clock {
        let start = Instant::now();
        Arc::new(move || start.elapsed().as_secs_f64())
    }

    /// The state lock; a wait over `LOCK_WAIT_WARN` logs WARN `claude-usage: lock waited`
    /// with the public caller's file:line (the lock is never held over IO, so a long wait is
    /// a bug).
    #[track_caller]
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        match self.inner.try_lock() {
            Ok(guard) => return guard,
            Err(std::sync::TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        let started = Instant::now();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let waited = started.elapsed();
        if waited > LOCK_WAIT_WARN {
            tracing::warn!(
                caller = %std::panic::Location::caller(),
                thread = std::thread::current().name().unwrap_or("?"),
                waited_ms = waited.as_millis() as u64,
                "claude-usage: lock waited"
            );
        }
        guard
    }

    fn state<'a>(inner: &'a mut Inner, token: &str) -> &'a mut FetchState {
        let key = token_key(token);
        let Inner { conn, states, .. } = inner;
        states.entry(key.clone()).or_insert_with(|| {
            let cached: Option<(String, f64)> = conn
                .query_row(
                    "SELECT data, at FROM claude_usage_cache WHERE token_key = ?1",
                    params![key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .unwrap_or_else(|err| {
                    tracing::warn!(key = %key, error = %err, "claude-usage: cache read failed");
                    None
                });
            let (data, stale_at) = match cached {
                Some((text, at)) => (
                    serde_json::from_str::<Value>(&text)
                        .map_err(|err| {
                            tracing::warn!(key = %key, error = %err, "claude-usage: cache entry corrupt");
                        })
                        .ok()
                        .filter(Value::is_object),
                    Some(at),
                ),
                None => (None, None),
            };
            FetchState {
                data,
                fetched_at: f64::NEG_INFINITY,
                blocked_until: 0.0,
                failures: 0,
                stale_at,
            }
        })
    }

    /// A copy of the token's fetch state (tests, diagnostics).
    #[track_caller]
    pub fn state_for(&self, token: &str) -> FetchState {
        Self::state(&mut self.lock(), token).clone()
    }

    /// (last good payload, epoch seconds it was fetched): memory, else disk.
    #[track_caller]
    pub fn last_known(&self, token: &str) -> (Option<Value>, Option<f64>) {
        let mut inner = self.lock();
        let s = Self::state(&mut inner, token);
        (s.data.clone(), s.stale_at)
    }

    /// Merges a claude turn's rate-limit windows (usage API shape, see
    /// `stream::rate_limit_windows`) into the token's cache when they are newer; true when the
    /// cache changed. Per window, newer = a later `resets_at` (to the minute: the API stamps
    /// `…:59:59.72`, the turn whole seconds), or the same window with higher use (use only
    /// grows inside a window). A turn that ends after a fetch never rolls its numbers back.
    #[track_caller]
    pub fn record_turn(&self, token: &str, windows: &Value, at: f64) -> bool {
        let Some(windows) = windows.as_object() else {
            return false;
        };
        let mut inner = self.lock();
        let now = (self.clock)();
        let state = Self::state(&mut inner, token);
        let mut data = state
            .data
            .clone()
            .and_then(|d| d.as_object().cloned())
            // silent-ok: no cached payload yet = start from an empty one
            .unwrap_or_default();
        let mut changed = false;
        for (name, new) in windows {
            if window_is_newer(new, data.get(name)) {
                data.insert(name.clone(), new.clone());
                changed = true;
            }
        }
        if !changed {
            return false;
        }
        let data = Value::Object(data);
        state.data = Some(data.clone());
        state.fetched_at = now;
        let at = state.stale_at.map_or(at, |s| s.max(at));
        state.stale_at = Some(at);
        let key = token_key(token);
        if let Err(err) = inner.conn.execute(
            "INSERT OR REPLACE INTO claude_usage_cache (token_key, data, at) VALUES (?1, ?2, ?3)",
            params![key, data.to_string(), at],
        ) {
            tracing::warn!(key = %key, error = %err, "claude-usage: turn usage cache write failed");
        }
        tracing::debug!(key = %key, "claude-usage: turn usage recorded");
        true
    }

    /// Usage payload: at most one HTTP call per `CACHE_TTL_S` across all callers. After a 429
    /// no call until the longer of Retry-After and the back-off (300 s doubling to 3600 s).
    /// Blocking, but the lock is released over the HTTP call: a caller that finds a call in
    /// flight for the token gets the last known payload (else status 0) without waiting.
    #[track_caller]
    pub fn fetch(&self, token: &str) -> Result<Value, UsageError> {
        self.fetch_with(token, false)
    }

    /// `fetch`; `force` (Refresh button, `!usagedash post`) skips the TTL cache only — the
    /// 429 back-off still holds.
    #[track_caller]
    pub fn fetch_with(&self, token: &str, force: bool) -> Result<Value, UsageError> {
        let mut inner = self.lock();
        let now = (self.clock)();
        let state = Self::state(&mut inner, token);
        let stale = |s: &FetchState, status, retry_in| UsageError {
            status,
            retry_in,
            stale: s.data.clone(),
            stale_at: s.stale_at,
        };
        let key = token_key(token);
        if now < state.blocked_until {
            tracing::debug!(
                key = %key,
                retry_in = state.blocked_until - now,
                force,
                "claude-usage: fetch blocked"
            );
            return Err(stale(state, 429, Some(state.blocked_until - now)));
        }
        if !force
            && let Some(data) = &state.data
            && now - state.fetched_at < CACHE_TTL_S
        {
            tracing::debug!(key = %key, "claude-usage: cache hit");
            return Ok(data.clone());
        }
        if inner.in_flight.contains(&key) {
            let state = Self::state(&mut inner, token);
            tracing::info!(
                key = %key,
                force,
                has_data = state.data.is_some(),
                caller = %std::panic::Location::caller(),
                "claude-usage: fetch in flight; last known served"
            );
            return state.data.clone().ok_or_else(|| stale(state, 0, None));
        }
        inner.in_flight.insert(key.clone());
        drop(inner);
        let caller = std::panic::Location::caller();
        tracing::info!(key = %key, force, %caller, "claude-usage: http start");
        let started = Instant::now();
        let mut in_flight = InFlight {
            fetcher: self,
            key: Some(key.clone()),
        };
        let reply = self.http.get(
            USAGE_URL,
            &[
                ("Authorization", format!("Bearer {token}")),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
        );
        let ms = started.elapsed().as_millis() as u64;
        tracing::info!(key = %key, status = reply.status, ms, "claude-usage: http done");
        in_flight.key = None;
        let mut inner = self.lock();
        inner.in_flight.remove(&key);
        let state = Self::state(&mut inner, token);
        if reply.status == 429 {
            state.failures += 1;
            // Retry-After only lengthens the wait: the endpoint sends "0", which alone meant
            // no back-off.
            let retry_after = parse_retry_after(
                reply
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
                    .map(|(_, v)| v.as_str()),
            );
            let backoff = (BACKOFF_MIN_S * 2f64.powi(state.failures as i32 - 1)).min(BACKOFF_MAX_S);
            let wait = retry_after.unwrap_or(0.0).max(backoff);
            state.blocked_until = now + wait;
            tracing::warn!(
                key = %key,
                status = 429,
                ms,
                retry_in = wait,
                count = state.failures,
                force,
                "claude-usage: fetch rate-limited"
            );
            return Err(stale(state, 429, Some(wait)));
        }
        let payload = match reply.body {
            Some(body) if reply.status == 200 && body.is_object() => body,
            body => {
                tracing::warn!(
                    key = %key,
                    status = reply.status,
                    ms,
                    reason = if reply.status == 200 { "payload not an object" } else { "http status" },
                    has_body = body.is_some(),
                    force,
                    "claude-usage: fetch failed"
                );
                return Err(stale(state, reply.status, None));
            }
        };
        tracing::info!(key = %key, status = 200, ms, force, "claude-usage: fetched");
        let at = epoch_now();
        state.data = Some(payload.clone());
        state.fetched_at = now;
        state.failures = 0;
        state.stale_at = Some(at);
        if let Err(err) = inner.conn.execute(
            "INSERT OR REPLACE INTO claude_usage_cache (token_key, data, at) VALUES (?1, ?2, ?3)",
            params![key, payload.to_string(), at],
        ) {
            tracing::warn!(key = %key, error = %err, "claude-usage: cache write failed");
        }
        Ok(payload)
    }

    /// `fetch` for callers that only need data-or-None (badge, warmup).
    #[track_caller]
    pub fn fetch_opt(&self, token: &str) -> Option<Value> {
        self.fetch(token)
            .map_err(|e| tracing::debug!(error = %e, "claude-usage: fetch dropped"))
            .ok()
    }
}

/// Clears a token's in-flight mark if the HTTP call unwinds (a panic would otherwise leave
/// every later fetch serving last known forever). Disarmed (`key = None`) on the normal path,
/// which clears the mark under its own lock.
struct InFlight<'a> {
    fetcher: &'a UsageFetcher,
    key: Option<String>,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            tracing::error!(key = %key, "claude-usage: http call unwound; in-flight mark cleared");
            self.fetcher.lock().in_flight.remove(&key);
        }
    }
}

/// `AccountHooks::payload`: the dir's fresh payload, else its last known one.
pub fn payload_hook(fetcher: Arc<UsageFetcher>) -> PayloadHook {
    Arc::new(move |dir: &str| {
        let token = oauth_token(dir)?;
        fetcher
            .fetch_opt(&token)
            .or_else(|| fetcher.last_known(&token).0)
    })
}

fn pct(window: Option<&Value>) -> Option<i64> {
    let util = window?.get("utilization")?.as_f64()?;
    Some(util.round_ties_even().clamp(0.0, 100.0) as i64)
}

/// An account's 5h / weekly use in whole percent (0..=100), for the job summary card; a side is
/// None when the payload lacks it (a plan without a 5h window, e.g. Ultra, has only weekly).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub five_hour: Option<i64>,
    pub seven_day: Option<i64>,
    /// The month window (OpenCode Go reports one; the Claude payload never does).
    pub month: Option<i64>,
    /// A per-model weekly cap inside the 7d window (`(name, percent)`): the payload's active
    /// `limits[]` row of kind `weekly_scoped`, named by its `scope.model.display_name` (owner
    /// 2026-11-12: the cards draw it after 7d; recorded shape in
    /// `tests/fixtures/claude_oauth_usage_weekly_scoped.json`). None = no such row.
    pub scoped: Option<(String, i64)>,
    /// When each window resets (OpenCode Go's `resetsAt`, Claude's `resets_at`; owner
    /// 2026-11-19); the bars append `↻ <time left>`.
    pub resets: Resets,
}

/// Reset time per window, unix seconds; `None` = unknown (no bar suffix).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resets {
    pub five_hour: Option<i64>,
    pub seven_day: Option<i64>,
    pub month: Option<i64>,
}

/// The payload's [`Limits`]; None only when neither window has a numeric utilization.
pub fn limits(data: &Value) -> Option<Limits> {
    let limits = Limits {
        five_hour: pct(data.get("five_hour")),
        seven_day: pct(data.get("seven_day")),
        month: None,
        scoped: scoped_weekly(data),
        resets: Resets {
            five_hour: reset_of(data.get("five_hour")),
            seven_day: reset_of(data.get("seven_day")),
            month: None,
        },
    };
    (limits.five_hour.is_some() || limits.seven_day.is_some()).then_some(limits)
}

/// A window's `resets_at` as unix seconds; None when absent or unparseable.
fn reset_of(window: Option<&Value>) -> Option<i64> {
    let text = window?.get("resets_at")?.as_str()?;
    parse_iso(text).map(|at| at.timestamp())
}

/// The first active `weekly_scoped` row of `limits[]` with a model name and a numeric percent,
/// as `(display_name, percent clamped 0..=100)`; None when the payload has no such row.
fn scoped_weekly(data: &Value) -> Option<(String, i64)> {
    data.get("limits")?.as_array()?.iter().find_map(|row| {
        if row.get("kind")?.as_str()? != "weekly_scoped" || !row.get("is_active")?.as_bool()? {
            return None;
        }
        let name = row
            .get("scope")?
            .get("model")?
            .get("display_name")?
            .as_str()?
            .trim();
        if name.is_empty() {
            return None;
        }
        let percent = row.get("percent")?.as_f64()?;
        Some((
            name.to_owned(),
            percent.round_ties_even().clamp(0.0, 100.0) as i64,
        ))
    })
}

/// The plan has no 5h window: the payload reads a weekly figure but no 5h one (absent, `null`,
/// or neither a utilization nor a `resets_at`; a reset alone = a window whose figure is not in
/// yet). Renderers say so instead of "no data".
pub fn no_five_hour_limit(data: Option<&Value>) -> bool {
    let Some(data) = data else {
        return false;
    };
    let five = data.get("five_hour");
    let reset = five.and_then(|f| f.get("resets_at")).is_some_and(truthy);
    pct(data.get("seven_day")).is_some() && pct(five).is_none() && !reset
}

/// The text renderers show in place of a 5h figure the plan does not have.
pub fn no_five_hour_text() -> &'static str {
    t!(th: "ไม่มี 5h limit", en: "No 5h limit")
}

/// ISO-8601 with or without offset (`Z` accepted); a naive value is read as UTC.
pub fn parse_iso(text: &str) -> Option<DateTime<Utc>> {
    // silent-ok: pure Option parser: unparsable timestamp is None, callers handle it
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.with_timezone(&Utc));
    }
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
        .map(|n| n.and_utc())
}

/// `01:00/Thu`: the 5h `resets_at` as `HH:MM` and the weekly one as a weekday, both in `tz`,
/// rounded to the nearest minute (the API sends `00:59:59.72…`; claude.ai shows `01:00`);
/// `?` for a side that is missing, unparseable or already past.
pub fn format_reset_short<Tz: TimeZone>(
    five: Option<&str>,
    week: Option<&str>,
    now: DateTime<Utc>,
    tz: &Tz,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let side = |at: Option<&str>, fmt: &str| {
        at.filter(|s| !s.is_empty())
            .and_then(parse_iso)
            .filter(|at| *at > now)
            .map_or("?".to_owned(), |at| {
                let at = chrono::DurationRound::duration_round(at, chrono::TimeDelta::minutes(1))
                    .unwrap_or(at);
                at.with_timezone(tz).format(fmt).to_string()
            })
    };
    format!("{}/{}", side(five, "%H:%M"), side(week, "%a"))
}

/// The `tokens` record a finished turn is stored with: badge, billed, plus the cache counters
/// the backend reported. A missing counter is LEFT OUT, never written as 0.
pub fn turn_token_record(badge: Option<&str>, billed: i64, raw: Option<&Value>) -> Value {
    let mut record = Map::new();
    record.insert("badge".into(), json!(badge));
    record.insert("billed".into(), json!(billed));
    if let Some(raw) = raw.and_then(Value::as_object) {
        for (from, to) in [
            ("input_tokens", "input"),
            ("cache_read_tokens", "cache_read"),
            ("cache_write_tokens", "cache_write"),
        ] {
            if let Some(n) = raw.get(from).and_then(Value::as_f64) {
                record.insert(to.into(), json!(n as i64));
            }
        }
    }
    Value::Object(record)
}

// ── warmup ───────────────────────────────────────────────────────────

/// The usage API lags behind a ping: hold off this long after one. Failures (ping or usage
/// fetch) back off exponentially up to `WARMUP_BACKOFF_MAX_S`.
pub const WARMUP_COOLDOWN_S: f64 = 600.0;
pub const WARMUP_BACKOFF_MAX_S: f64 = 3600.0;
const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const WARMUP_DEFAULTS: [&str; 4] = ["mon-fri", "06:00", "18:30", "7"];

/// Working hours: weekdays (Mon = 0), `start <= local time < end`, at a fixed UTC offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmupWindow {
    pub days: BTreeSet<u32>,
    pub start: NaiveTime,
    pub end: NaiveTime,
    pub tz: FixedOffset,
}

fn parse_days(raw: &str) -> Result<BTreeSet<u32>, String> {
    let index = |s: &str| {
        WEEKDAYS
            .iter()
            .position(|d| *d == s.trim())
            .map(|i| i as u32)
            .ok_or_else(|| format!("unknown day {:?}", s.trim()))
    };
    let mut days = BTreeSet::new();
    for part in raw.to_lowercase().split(',') {
        let part = part.trim();
        let (lo, hi) = part.split_once('-').unwrap_or((part, part));
        let (a, b) = (index(lo)?, index(hi)?);
        days.extend((0..=(b + 7 - a) % 7).map(|i| (a + i) % 7));
    }
    Ok(days)
}

fn parse_time(raw: &str) -> Result<NaiveTime, String> {
    let padded = format!("{raw:0>5}"); // "6:00" -> "06:00"
    NaiveTime::parse_from_str(&padded, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(&padded, "%H:%M:%S"))
        .map_err(|e| e.to_string())
}

fn parse_tz(raw: &str) -> Result<FixedOffset, String> {
    let hours: f64 = raw.parse().map_err(|_| format!("not a number: {raw:?}"))?;
    if !(-12.0..=14.0).contains(&hours) {
        return Err(format!("offset {hours} outside -12..14"));
    }
    FixedOffset::east_opt((hours * 3600.0).round() as i32).ok_or_else(|| "bad offset".into())
}

/// `[claude] auto_warmup*`: on/off (default on), loop interval in minutes (default 5, min 1;
/// bad value = 5) and the working-hours window ([`parse_warmup_window`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmupSettings {
    pub enabled: bool,
    pub interval: Duration,
    pub window: WarmupWindow,
}

impl WarmupSettings {
    pub fn from_settings(s: &common::config::Settings) -> Self {
        let minutes = s.int(keys::CLAUDE_AUTO_WARMUP_INTERVAL_MIN, 1, 24 * 60);
        let (window, _) = parse_warmup_window(
            &s.str(keys::CLAUDE_AUTO_WARMUP_DAYS),
            &s.str(keys::CLAUDE_AUTO_WARMUP_START),
            &s.str(keys::CLAUDE_AUTO_WARMUP_END),
            &s.str(keys::CLAUDE_AUTO_WARMUP_TZ_OFFSET),
        );
        WarmupSettings {
            enabled: s.bool(keys::CLAUDE_AUTO_WARMUP),
            interval: Duration::from_secs(minutes as u64 * 60),
            window,
        }
    }
}

/// Validate `[claude] auto_warmup_days/start/end/tz_offset`. Empty = default; an invalid
/// value warns and uses its default; start not before end falls back to 06:00-18:30.
/// Returns the window and the warnings (also logged).
pub fn parse_warmup_window(
    days: &str,
    start: &str,
    end: &str,
    tz_offset: &str,
) -> (WarmupWindow, Vec<String>) {
    let mut warnings = Vec::new();
    let mut pick = |name: &str, raw: &str, default: &str| -> String {
        let raw = raw.trim();
        let raw = if raw.is_empty() { default } else { raw };
        let ok = match name {
            "days" => parse_days(raw).err(),
            "start" | "end" => parse_time(raw).err(),
            _ => parse_tz(raw).err(),
        };
        match ok {
            None => raw.to_string(),
            Some(e) => {
                warnings.push(format!(
                    "[claude] auto_warmup_{name} = {raw:?} invalid ({e}); using {default:?}"
                ));
                default.to_string()
            }
        }
    };
    let d = pick("days", days, WARMUP_DEFAULTS[0]);
    let s = pick("start", start, WARMUP_DEFAULTS[1]);
    let e = pick("end", end, WARMUP_DEFAULTS[2]);
    let z = pick("tz_offset", tz_offset, WARMUP_DEFAULTS[3]);
    // Every value parsed above or is a default that parses.
    let mut window = WarmupWindow {
        // silent-ok: value validated above or is a default that parses
        days: parse_days(&d).unwrap_or_default(),
        // silent-ok: value validated above or is a default that parses
        start: parse_time(&s).unwrap_or_default(),
        // silent-ok: value validated above or is a default that parses
        end: parse_time(&e).unwrap_or_default(),
        tz: parse_tz(&z).unwrap_or_else(|_| FixedOffset::east_opt(0).expect("zero offset")),
    };
    if window.start >= window.end {
        warnings.push(format!(
            "[claude] auto_warmup_start {} not before end {}; using 06:00-18:30",
            window.start, window.end
        ));
        window.start = NaiveTime::from_hms_opt(6, 0, 0).expect("valid time");
        window.end = NaiveTime::from_hms_opt(18, 30, 0).expect("valid time");
    }
    for w in &warnings {
        tracing::warn!(reason = %w, "claude-usage: warmup setting invalid");
    }
    (window, warnings)
}

/// True on a configured day between start (inclusive) and end (exclusive), local to the offset.
pub fn is_warmup_window(now: DateTime<Utc>, window: &WarmupWindow) -> bool {
    let local = now.with_timezone(&window.tz);
    let time = local.time();
    window
        .days
        .contains(&local.weekday().num_days_from_monday())
        && window.start <= time
        && time < window.end
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// True when the 5h window has no running countdown: `resets_at` already passed (its stale
/// utilization is ignored), or no `resets_at` and 0% used. Naive `resets_at` = UTC; an
/// unparseable one counts as not idle.
pub fn is_session_idle(data: Option<&Value>) -> bool {
    let Some(five) = data
        .and_then(|d| d.get("five_hour"))
        .filter(|f| f.is_object())
    else {
        return false;
    };
    let Some(util) = five.get("utilization").and_then(Value::as_f64) else {
        return false;
    };
    match five.get("resets_at").filter(|r| truthy(r)) {
        Some(Value::String(s)) => parse_iso(s).is_some_and(|reset| reset <= Utc::now()),
        Some(_) => false,
        None => util == 0.0,
    }
}

/// `claude` args for the ping, isolated from the owner's setup: no saved session, no MCP
/// servers, project settings only (the temp cwd has none, so no user hooks).
pub fn warmup_args(model: &str, effort: &str) -> Vec<String> {
    [
        "-p",
        "ping",
        "--model",
        model,
        "--effort",
        effort,
        "--output-format",
        "json",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "project",
    ]
    .map(String::from)
    .to_vec()
}

fn temp_cwd() -> std::io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "saengharness-warmup-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn drain<R: Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(mut r) = r {
            let mut bytes = Vec::new();
            if let Err(err) = r.read_to_end(&mut bytes) {
                tracing::warn!(error = %err, len = bytes.len(), reason = "partial output kept", "claude-usage: warmup output read failed");
            }
            out = String::from_utf8_lossy(&bytes).into_owned();
        }
        out
    })
}

/// Run `program args` in a fresh temp dir with `env`; kill the tree after `timeout_s`.
/// `(true, "warmup triggered")` on exit 0, else `(false, "exit N: detail" | "timeout after Ns"
/// | spawn error)`. Blocking.
pub fn run_ping(
    program: &Program,
    inputs: &ProgramInputs,
    args: &[String],
    env: &[(String, String)],
    timeout_s: u64,
) -> (bool, String) {
    let cwd = match temp_cwd() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "claude-usage: warmup temp dir failed");
            return (false, e.to_string());
        }
    };
    let started = Instant::now();
    let result = run_in(program, inputs, args, env, timeout_s, &cwd);
    let ms = started.elapsed().as_millis() as u64;
    if let Err(err) = std::fs::remove_dir_all(&cwd) {
        tracing::warn!(path = %cwd.display(), error = %err, "claude-usage: warmup temp dir not removed");
    }
    match &result {
        (true, _) => tracing::info!(outcome = "ok", ms, "claude-usage: warmup ping"),
        (false, msg) => tracing::warn!(
            ms,
            len = msg.len(),
            preview = %msg.chars().take(120).collect::<String>(),
            "claude-usage: warmup ping failed"
        ),
    }
    result
}

fn run_in(
    program: &Program,
    inputs: &ProgramInputs,
    args: &[String],
    env: &[(String, String)],
    timeout_s: u64,
    cwd: &Path,
) -> (bool, String) {
    use common::process::{ConsoleMode, JobObject, SpawnSpec, std_command};
    use std::process::Stdio;
    let spec = SpawnSpec {
        program,
        inputs,
        args: args.iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = match std_command(&spec) {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    cmd.envs(env.iter().map(|(k, v)| (k, v)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    let job = JobObject::new();
    job.assign(child.id());
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + Duration::from_secs(timeout_s);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => break None,
        }
    };
    let Some(code) = code else {
        tracing::warn!(timeout_s, "claude-usage: warmup ping timed out");
        if !common::process::kill_process_tree(child.id()) {
            tracing::warn!(
                reason = "tree kill failed",
                "claude-usage: warmup kill fallback"
            );
            if let Err(err) = child.kill() {
                tracing::warn!(error = %err, "claude-usage: warmup kill failed");
            }
        }
        if let Err(err) = child.wait() {
            tracing::warn!(error = %err, "claude-usage: warmup wait failed");
        }
        drop(job);
        return (false, format!("timeout after {timeout_s}s"));
    };
    let (out, err) = (
        out.join().unwrap_or_else(|_| {
            tracing::warn!(
                reason = "stdout drain thread panicked",
                "claude-usage: warmup output lost"
            );
            String::new()
        }),
        err.join().unwrap_or_else(|_| {
            tracing::warn!(
                reason = "stderr drain thread panicked",
                "claude-usage: warmup output lost"
            );
            String::new()
        }),
    );
    if code == 0 {
        return (true, "warmup triggered".into());
    }
    let detail = if err.trim().is_empty() { out } else { err };
    (false, format!("exit {code}: {}", detail.trim()))
}

/// Env for a warmup ping on `dir`; None = the account new threads get (`thread_account(None)`),
/// not the stored default.
pub fn warmup_env(acc: &Accounts, dir: Option<&str>) -> Vec<(String, String)> {
    acc.env_for(&dir.map_or_else(|| acc.thread_account(None), str::to_string))
}

/// The real ping (`haiku`/`low`, 60 s) on profile `dir`.
pub fn trigger_warmup(acc: &Accounts, inputs: &ProgramInputs, dir: &str) -> (bool, String) {
    run_ping(
        &Program::Claude,
        inputs,
        &warmup_args("haiku", "low"),
        &warmup_env(acc, Some(dir)),
        60,
    )
}

/// What a warmup tick reads, injected.
pub trait WarmupDeps: Send + Sync {
    fn in_window(&self) -> bool;
    /// Monotonic seconds.
    fn now(&self) -> f64;
    /// Every profile dir, registry order.
    fn dirs(&self) -> Vec<String>;
    fn token(&self, dir: &str) -> Option<String>;
    /// The account email behind `dir` (`Accounts::account_email`); None = unknown.
    fn email(&self, dir: &str) -> Option<String>;
    fn fetch(&self, token: &str) -> Option<Value>;
    fn trigger(&self, dir: &str) -> (bool, String);
}

/// The account behind a profile dir: `email:<lowercase email>` (dirs logged in separately to
/// one email hold different tokens yet are one account), else its token's key (cloned
/// `~/.claude-N` dirs sharing one token), else `dir:<dir>` while the dir has no token.
pub fn account_identity(email: Option<&str>, token: Option<&str>, dir: &str) -> String {
    match (email.map(str::trim).filter(|e| !e.is_empty()), token) {
        (Some(email), _) => format!("email:{}", email.to_lowercase()),
        (None, Some(token)) => token_key(token),
        (None, None) => format!("dir:{dir}"),
    }
}

/// Cooldown / back-off of one account.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WarmupState {
    pub not_before: f64,
    pub failures: u32,
}

impl WarmupState {
    pub fn defer(&mut self, now: f64, failed: bool) {
        let wait = if failed {
            self.failures += 1;
            (WARMUP_COOLDOWN_S * 2f64.powi(self.failures as i32 - 1)).min(WARMUP_BACKOFF_MAX_S)
        } else {
            self.failures = 0;
            WARMUP_COOLDOWN_S
        };
        self.not_before = now + wait;
    }
}

/// Per-account state between ticks, keyed by `account_identity`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Warmup {
    accounts: HashMap<String, WarmupState>,
}

impl Warmup {
    /// The state of `identity` (default when never seen).
    pub fn state(&self, identity: &str) -> WarmupState {
        // silent-ok: Option lookup: never-seen identity gets the default state
        self.accounts.get(identity).cloned().unwrap_or_default()
    }

    /// Every account (once, however many dirs share its token) whose 5h window is idle,
    /// inside working hours, outside its own cooldown/back-off: ping it. True = a ping succeeded.
    pub fn tick(&mut self, enabled: bool, deps: &dyn WarmupDeps) -> bool {
        if !enabled || !deps.in_window() {
            tracing::debug!(enabled, "claude-usage: warmup tick idle");
            return false;
        }
        let now = deps.now();
        let mut pinged = false;
        // `done`: accounts settled this tick (pinged, or their 5h window is busy). A dir whose
        // token is missing/dead or whose ping fails leaves its account open for the next clone;
        // the back-off lands once, after the loop, on accounts no clone settled.
        let mut done = HashSet::new();
        let mut failed = HashMap::new();
        for dir in deps.dirs() {
            let token = deps.token(&dir);
            let identity = account_identity(deps.email(&dir).as_deref(), token.as_deref(), &dir);
            let account = log_account(&dir);
            if done.contains(&identity) {
                tracing::debug!(account = %account, reason = "shares an account already checked", "claude-usage: warmup skipped");
                continue;
            }
            let state = self.accounts.entry(identity.clone()).or_default();
            if now < state.not_before {
                tracing::debug!(account = %account, reason = "cooldown", retry_in = state.not_before - now, "claude-usage: warmup skipped");
                continue;
            }
            let Some(token) = token else {
                tracing::debug!(account = %account, reason = "no oauth token", "claude-usage: warmup skipped");
                continue;
            };
            let Some(data) = deps.fetch(&token) else {
                tracing::warn!(account = %account, "claude-usage: warmup fetch failed");
                failed.insert(identity, account);
                continue;
            };
            if !is_session_idle(Some(&data)) {
                let reason = if no_five_hour_limit(Some(&data)) {
                    "no 5h window"
                } else {
                    "5h window active"
                };
                tracing::debug!(account = %account, reason, "claude-usage: warmup skipped");
                done.insert(identity);
                continue;
            }
            let (ok, _) = deps.trigger(&dir);
            tracing::info!(
                account = %account,
                outcome = if ok { "ok" } else { "failed" },
                "claude-usage: warmup triggered"
            );
            if ok {
                state.defer(now, false);
                done.insert(identity);
                pinged = true;
            } else {
                failed.insert(identity, account);
            }
        }
        for (identity, account) in failed.into_iter().filter(|(i, _)| !done.contains(i)) {
            let state = self.accounts.entry(identity).or_default();
            state.defer(now, true);
            tracing::warn!(
                account = %account,
                count = state.failures,
                retry_in = state.not_before - now,
                "claude-usage: warmup backed off"
            );
        }
        pinged
    }
}

/// Production deps: every registered profile, shared fetcher, configured window.
pub struct LiveWarmup {
    pub accounts: Arc<Accounts>,
    pub fetcher: Arc<UsageFetcher>,
    pub inputs: ProgramInputs,
    pub window: WarmupWindow,
    pub clock: Clock,
}

impl WarmupDeps for LiveWarmup {
    fn in_window(&self) -> bool {
        is_warmup_window(Utc::now(), &self.window)
    }
    fn now(&self) -> f64 {
        (self.clock)()
    }
    fn dirs(&self) -> Vec<String> {
        self.accounts.account_dirs()
    }
    fn token(&self, dir: &str) -> Option<String> {
        oauth_token(dir)
    }
    fn email(&self, dir: &str) -> Option<String> {
        self.accounts.account_email(dir)
    }
    fn fetch(&self, token: &str) -> Option<Value> {
        self.fetcher.fetch_opt(token)
    }
    fn trigger(&self, dir: &str) -> (bool, String) {
        trigger_warmup(&self.accounts, &self.inputs, dir)
    }
}

/// Every `interval`: one tick off the async workers. Returns at once when disabled; a
/// panicking tick is logged and the loop goes on.
pub async fn run_warmup_loop(enabled: bool, interval: Duration, deps: Arc<dyn WarmupDeps>) {
    if !enabled {
        tracing::info!(reason = "disabled", "claude-usage: warmup loop off");
        return;
    }
    tracing::info!(
        interval_s = interval.as_secs(),
        "claude-usage: warmup loop started"
    );
    let state = Arc::new(Mutex::new(Warmup::default()));
    loop {
        let (state, deps) = (state.clone(), deps.clone());
        let tick = tokio::task::spawn_blocking(move || {
            let _busy = common::busy::hold("warmup");
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tick(true, deps.as_ref())
        });
        if let Err(err) = tick.await {
            tracing::error!(error = %err, "claude-usage: warmup tick panicked");
        }
        tokio::time::sleep(interval).await;
    }
}
