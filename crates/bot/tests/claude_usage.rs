//! Claude usage (usage-owned cases: session badge, account
//! bracket, `turn_token_record`) and the shared fetch (one shared fetch per token:
//! cache TTL, 429 back-off, Retry-After). HTTP and clock are faked; nothing touches the network.

use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::claude::usage::{
    self, BACKOFF_MAX_S, CACHE_TTL_S, HttpReply, Limits, ReqwestUsageHttp, UsageFetcher, UsageHttp,
    limits, no_five_hour_limit, parse_retry_after, turn_token_record,
};
use chrono::{TimeZone, Utc};
use serde_json::{Value, json};

/// (status, JSON body, headers).
type Reply = (u16, Option<Value>, Vec<(String, String)>);

struct FakeHttp {
    calls: Mutex<Vec<String>>,
    reply: Mutex<Reply>,
}

impl UsageHttp for FakeHttp {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> HttpReply {
        assert!(
            headers
                .iter()
                .any(|(k, v)| *k == "Authorization" && v.starts_with("Bearer "))
        );
        self.calls.lock().unwrap().push(url.to_string());
        let (status, body, headers) = self.reply.lock().unwrap().clone();
        HttpReply {
            status,
            body,
            headers,
        }
    }
}

struct Fx {
    clock: Arc<Mutex<f64>>,
    http: Arc<FakeHttp>,
    fetcher: UsageFetcher,
    _tmp: tempfile::TempDir,
}

impl Fx {
    fn calls(&self) -> usize {
        self.http.calls.lock().unwrap().len()
    }
    fn reply(&self, status: u16, body: Option<Value>, headers: &[(&str, &str)]) {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        *self.http.reply.lock().unwrap() = (status, body, headers);
    }
    fn advance(&self, s: f64) {
        *self.clock.lock().unwrap() += s;
    }
    fn set(&self, t: f64) {
        *self.clock.lock().unwrap() = t;
    }
    fn now(&self) -> f64 {
        *self.clock.lock().unwrap()
    }
    fn wait(&self) -> f64 {
        self.fetcher.state_for("tok").blocked_until - self.now()
    }
}

fn payload() -> Value {
    json!({"five_hour": {"utilization": 10}})
}

fn fetcher_at(db: &Path) -> Fx {
    let clock = Arc::new(Mutex::new(1_000.0));
    let http = Arc::new(FakeHttp {
        calls: Mutex::new(Vec::new()),
        reply: Mutex::new((200, Some(payload()), Vec::new())),
    });
    let c = clock.clone();
    let conn = common::store::open(db, &[bot::MIGRATIONS]).unwrap();
    let fetcher = UsageFetcher::new(http.clone(), conn, Arc::new(move || *c.lock().unwrap()));
    Fx {
        _tmp: tempfile::tempdir().unwrap(),
        clock,
        http,
        fetcher,
    }
}

fn fx() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let mut f = fetcher_at(&tmp.path().join("bot.db"));
    f._tmp = tmp;
    f
}

// ── shared fetch ─────────────────────────────────────────────────────

#[test]
fn cache_shared_across_callers() {
    let f = fx();
    assert_eq!(f.fetcher.fetch("tok").unwrap(), payload());
    f.advance(CACHE_TTL_S - 1.0);
    assert_eq!(f.fetcher.fetch_opt("tok"), Some(payload()));
    assert_eq!(f.calls(), 1);
    f.advance(2.0);
    f.fetcher.fetch("tok").unwrap();
    assert_eq!(f.calls(), 2);
}

#[test]
fn http_429_honours_retry_after_without_calling_again() {
    let f = fx();
    f.reply(
        429,
        Some(json!({"error": {"type": "rate_limit_error"}})),
        &[("Retry-After", "900")],
    );
    let e = f.fetcher.fetch("tok").unwrap_err();
    assert!(e.status == 429 && e.rate_limited());
    assert!(e.to_string().contains("HTTP 429"));
    f.reply(200, Some(payload()), &[]);
    f.advance(899.0);
    assert!(f.fetcher.fetch("tok").unwrap_err().rate_limited());
    assert_eq!(f.fetcher.fetch_opt("tok"), None);
    assert_eq!(f.calls(), 1);
    f.advance(2.0);
    assert_eq!(f.fetcher.fetch("tok").unwrap(), payload());
    assert_eq!(f.calls(), 2);
}

#[test]
fn cache_ttl_is_five_minutes() {
    assert_eq!(CACHE_TTL_S, 300.0);
}

#[test]
fn force_refetches_within_ttl() {
    let f = fx();
    f.fetcher.fetch("tok").unwrap();
    f.advance(5.0);
    f.fetcher.fetch("tok").unwrap();
    assert_eq!(f.calls(), 1);
    assert_eq!(f.fetcher.fetch_with("tok", true).unwrap(), payload());
    assert_eq!(f.calls(), 2);
}

#[test]
fn force_still_honours_429_backoff() {
    let f = fx();
    f.reply(429, None, &[("Retry-After", "900")]);
    assert!(f.fetcher.fetch("tok").is_err());
    f.reply(200, Some(payload()), &[]);
    assert!(
        f.fetcher
            .fetch_with("tok", true)
            .unwrap_err()
            .rate_limited()
    );
    assert_eq!(f.calls(), 1);
}

#[test]
fn http_429_without_retry_after_backs_off_exponentially() {
    let f = fx();
    f.reply(429, None, &[]);
    let mut waits = Vec::new();
    for _ in 0..5 {
        assert!(f.fetcher.fetch("tok").is_err());
        waits.push(f.wait());
        f.set(f.fetcher.state_for("tok").blocked_until);
    }
    assert_eq!(waits, vec![300.0, 600.0, 1200.0, 2400.0, BACKOFF_MAX_S]);
    assert_eq!(f.calls(), 5);
}

#[test]
fn http_429_retry_after_zero_still_backs_off() {
    // The live endpoint answers 429 with "Retry-After: 0"; honouring it literally meant no
    // back-off at all and every caller re-hit the limit.
    let f = fx();
    f.reply(429, None, &[("retry-after", "0")]);
    let mut waits = Vec::new();
    for _ in 0..2 {
        let e = f.fetcher.fetch("tok").unwrap_err();
        waits.push(f.wait());
        assert!(!e.to_string().contains("retry in 0 s"), "{e}");
        f.set(f.fetcher.state_for("tok").blocked_until);
    }
    assert_eq!(waits, vec![300.0, 600.0]);
    assert_eq!(f.calls(), 2);
}

#[test]
fn other_failures_not_blocked_and_status_in_text() {
    let f = fx();
    f.reply(0, None, &[]);
    let e = f.fetcher.fetch("tok").unwrap_err();
    assert!(
        !e.rate_limited() && e.to_string().contains("network"),
        "{e}"
    );
    f.reply(500, None, &[]);
    assert!(
        f.fetcher
            .fetch("tok")
            .unwrap_err()
            .to_string()
            .contains("HTTP 500")
    );
    f.reply(200, Some(json!([1])), &[]);
    assert_eq!(
        f.fetcher.fetch("tok").unwrap_err().to_string(),
        "Usage API HTTP 200 (unexpected payload)"
    );
    assert_eq!(f.calls(), 3);
}

#[test]
fn parse_retry_after_cases() {
    for (value, expected) in [
        (Some("120"), Some(120.0)),
        (Some(" 5 "), Some(5.0)),
        (Some("soon"), None),
        (None, None),
        (Some("-3"), None),
    ] {
        assert_eq!(parse_retry_after(value), expected, "{value:?}");
    }
}

#[test]
fn failure_after_restart_hands_back_the_disk_copy_as_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let first = fetcher_at(&db);
    first.fetcher.fetch("tok").unwrap();
    // A new process: memory state empty, the disk cache seeds it.
    let second = fetcher_at(&db);
    second.reply(429, None, &[]);
    let e = second.fetcher.fetch("tok").unwrap_err();
    assert_eq!(e.stale, Some(payload()));
    assert!(e.stale_at.is_some());
    assert_eq!(second.fetcher.last_known("tok").0, Some(payload()));
    assert_eq!(second.fetcher.last_known("other").0, None);
}

// ── turn rate limits ─────────────────────────────────────────────────

fn window(util: f64, resets_at: &str) -> Value {
    json!({"utilization": util, "resets_at": resets_at})
}

#[test]
fn turn_windows_merge_only_when_newer_and_persist() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let f = fetcher_at(&db);
    f.fetcher.fetch("tok").unwrap();
    let (_, fetched_at) = f.fetcher.last_known("tok");
    let five = "2026-10-20T10:00:00+00:00";
    // API stamps `…:59:59.72`; the turn stamps whole seconds: same window.
    let five_api = "2026-10-20T09:59:59.720000+00:00";
    let at = fetched_at.unwrap() + 60.0;
    let turn = json!({"five_hour": window(25.0, five), "seven_day": window(61.0, "2026-10-21T20:00:00+00:00")});
    assert!(f.fetcher.record_turn("tok", &turn, at));
    assert_eq!(f.fetcher.last_known("tok"), (Some(turn.clone()), Some(at)));
    // Same window, lower use = an older reading; an earlier window = older too.
    let older = json!({"five_hour": window(20.0, five_api)});
    assert!(!f.fetcher.record_turn("tok", &older, at + 1.0));
    let earlier = json!({"five_hour": window(90.0, "2026-10-20T05:00:00+00:00")});
    assert!(!f.fetcher.record_turn("tok", &earlier, at + 2.0));
    assert_eq!(f.fetcher.last_known("tok"), (Some(turn.clone()), Some(at)));
    // A later window replaces even a higher figure; the other window stays.
    let next = json!({"five_hour": window(2.0, "2026-10-20T15:00:00+00:00")});
    assert!(f.fetcher.record_turn("tok", &next, at + 3.0));
    let merged = json!({"five_hour": window(2.0, "2026-10-20T15:00:00+00:00"), "seven_day": turn["seven_day"]});
    assert_eq!(
        f.fetcher.last_known("tok"),
        (Some(merged.clone()), Some(at + 3.0))
    );
    // A restart reads it back from disk.
    assert_eq!(fetcher_at(&db).fetcher.last_known("tok").0, Some(merged));
}

#[test]
fn turn_windows_seed_an_empty_cache() {
    let f = fx();
    let turn = json!({"five_hour": window(4.0, "2026-10-20T10:00:00+00:00")});
    assert!(f.fetcher.record_turn("tok", &turn, 5.0));
    assert_eq!(f.fetcher.last_known("tok"), (Some(turn.clone()), Some(5.0)));
    // Fresh numbers: a fetch inside the TTL serves them without HTTP.
    assert_eq!(f.fetcher.fetch("tok").unwrap(), turn);
    assert_eq!(f.calls(), 0, "recording never fetches");
}

// ── badge ────────────────────────────────────────────────────────────

fn lim(five_hour: i64, seven_day: Option<i64>) -> Option<Limits> {
    Some(Limits {
        five_hour: Some(five_hour),
        seven_day,
        ..Limits::default()
    })
}

#[test]
fn limits_show_both_windows_when_weekly_is_present() {
    let data = json!({"five_hour": {"utilization": 8}, "seven_day": {"utilization": 50}});
    assert_eq!(limits(&data), lim(8, Some(50)));
}

#[test]
fn limits_fall_back_to_five_hour_only_when_weekly_missing() {
    let data = json!({"five_hour": {"utilization": 8}});
    assert_eq!(limits(&data), lim(8, None));
}

#[test]
fn limits_clamp_and_round_half_to_even() {
    let data = json!({"five_hour": {"utilization": 2.5}, "seven_day": {"utilization": 130}});
    assert_eq!(limits(&data), lim(2, Some(100)));
}

#[test]
fn limits_keep_weekly_when_the_plan_has_no_five_hour_window() {
    let weekly_only = Some(Limits {
        five_hour: None,
        seven_day: Some(50),
        ..Limits::default()
    });
    for data in [
        json!({"seven_day": {"utilization": 50}}),
        json!({"five_hour": null, "seven_day": {"utilization": 50}}),
        json!({"five_hour": {"utilization": null}, "seven_day": {"utilization": 50}}),
    ] {
        assert_eq!(limits(&data), weekly_only, "{data}");
        assert!(no_five_hour_limit(Some(&data)), "{data}");
    }
}

#[test]
fn limits_none_only_when_both_windows_missing() {
    assert_eq!(limits(&json!({})), None);
    assert_eq!(limits(&json!({"five_hour": null, "seven_day": null})), None);
}

/// The real `oauth/usage` answer of a plan with a per-model weekly cap (recorded 2026-11-12,
/// `tests/fixtures/claude_oauth_usage_weekly_scoped.json`): `limits[]` holds the shared weekly
/// row (`weekly_all`, 36 %, what `seven_day` says too) and an active `weekly_scoped` row for one
/// model (`scope.model.display_name` = `Fable`, 72 %). The cards draw the scoped row after 7d
/// (owner 2026-11-12), named by the API, so a renamed or second model needs no code.
#[test]
fn limits_read_the_active_scoped_weekly_row_from_the_real_payload() {
    let data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/claude_oauth_usage_weekly_scoped.json"
    ))
    .unwrap();
    assert_eq!(
        limits(&data),
        Some(Limits {
            five_hour: None,
            seven_day: Some(36),
            month: None,
            scoped: Some(("Fable".into(), 72)),
            // Owner 2026-11-19: the payload's own `seven_day.resets_at`; `five_hour` is null.
            resets: bot::claude::usage::Resets {
                five_hour: None,
                seven_day: Some(
                    chrono::DateTime::parse_from_rfc3339("2026-11-18T20:00:00.223862+00:00")
                        .unwrap()
                        .timestamp()
                ),
                month: None,
            },
        })
    );
}

#[test]
fn limits_leave_scoped_empty_without_an_active_named_scoped_row() {
    let seven = json!({"utilization": 36});
    for data in [
        // no limits list at all (the shape before 2026-11)
        json!({"seven_day": seven}),
        json!({"seven_day": seven, "limits": null}),
        // only the shared row
        json!({"seven_day": seven, "limits": [{"kind": "weekly_all", "percent": 36, "scope": null}]}),
        // a scoped row that is not active
        json!({"seven_day": seven, "limits": [{"kind": "weekly_scoped", "percent": 72, "is_active": false,
            "scope": {"model": {"id": null, "display_name": "Fable"}}}]}),
        // active but nameless or without a percent
        json!({"seven_day": seven, "limits": [{"kind": "weekly_scoped", "percent": 72, "is_active": true,
            "scope": {"model": {"id": null, "display_name": ""}}}]}),
        json!({"seven_day": seven, "limits": [{"kind": "weekly_scoped", "percent": null, "is_active": true,
            "scope": {"model": {"id": null, "display_name": "Fable"}}}]}),
    ] {
        assert_eq!(limits(&data).and_then(|l| l.scoped), None, "{data}");
    }
}

#[test]
fn limits_clamp_the_scoped_percent_like_the_windows() {
    let data = json!({"seven_day": {"utilization": 10}, "limits": [
        {"kind": "weekly_scoped", "percent": 130.0, "is_active": true,
         "scope": {"model": {"id": "claude-fable-5-1", "display_name": "Fable"}}}]});
    assert_eq!(limits(&data).unwrap().scoped, Some(("Fable".into(), 100)));
}

#[test]
fn no_five_hour_limit_needs_a_weekly_window() {
    assert!(!no_five_hour_limit(None));
    assert!(!no_five_hour_limit(Some(&json!({}))));
    assert!(!no_five_hour_limit(Some(
        &json!({"five_hour": {"utilization": 1}, "seven_day": {"utilization": 50}})
    )));
    // A 5h reset without its figure yet: the window exists, only the number is missing.
    assert!(!no_five_hour_limit(Some(&json!({
        "five_hour": {"resets_at": "2026-10-24T18:00:00Z"},
        "seven_day": {"utilization": 50}
    }))));
}

#[test]
fn reset_short_rounds_the_api_one_second_early_stamp_to_the_minute() {
    // Real `resets_at` values end `:59:59.72…`; claude.ai shows the next whole minute.
    let now = Utc.with_ymd_and_hms(2026, 10, 24, 12, 0, 0).unwrap();
    let bkk = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
    assert_eq!(
        usage::format_reset_short(
            Some("2026-10-24T17:59:59.720828+00:00"),
            Some("2026-10-28T16:59:59.720850+00:00"),
            now,
            &bkk
        ),
        "01:00/Thu"
    );
}

fn write_json(path: &Path, value: Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, value.to_string()).unwrap();
}

#[test]
fn payload_hook_falls_back_to_last_known() {
    let f = fx();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("acc");
    write_json(
        &dir.join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "tok"}}),
    );
    let dir = dir.to_string_lossy().into_owned();
    let fetcher = Arc::new(f.fetcher);
    let hook = usage::payload_hook(fetcher.clone());
    assert_eq!(hook(&dir), Some(payload()));
    *f.clock.lock().unwrap() += CACHE_TTL_S + 1.0;
    *f.http.reply.lock().unwrap() = (503, None, Vec::new());
    assert_eq!(hook(&dir), Some(payload()));
    assert_eq!(hook(tmp.path().to_str().unwrap()), None);
}

// ── turn_token_record ────────────────────────────────────────────────

#[test]
fn turn_token_record_copies_cache_fields() {
    let raw = json!({
        "billed_tokens": 1200, "input_tokens": 900, "output_tokens": 300,
        "cache_read_tokens": 5000, "cache_write_tokens": 700,
    });
    assert_eq!(
        turn_token_record(Some("1.2k toks"), 1200, Some(&raw)),
        json!({"badge": "1.2k toks", "billed": 1200, "input": 900, "cache_read": 5000, "cache_write": 700})
    );
    let floats = turn_token_record(
        Some("b"),
        0,
        Some(&json!({"input_tokens": 900.0, "cache_read_tokens": 5.0})),
    );
    assert!(floats["input"].is_i64() && floats["input"] == 900);
    assert!(floats["cache_read"].is_i64() && floats["cache_read"] == 5);
}

#[test]
fn turn_token_record_omits_missing_fields() {
    let record = turn_token_record(
        Some("900 toks"),
        900,
        Some(&json!({"cache_read_tokens": 5000})),
    );
    assert_eq!(
        record,
        json!({"badge": "900 toks", "billed": 900, "cache_read": 5000})
    );
    assert_eq!(
        turn_token_record(None, 0, Some(&json!({}))),
        json!({"badge": null, "billed": 0})
    );
}

#[test]
fn turn_token_record_handles_none_raw() {
    assert_eq!(
        turn_token_record(Some("900 toks"), 900, None),
        json!({"badge": "900 toks", "billed": 900})
    );
    assert_eq!(
        turn_token_record(None, 0, Some(&json!("junk"))),
        json!({"badge": null, "billed": 0})
    );
}

/// Live check L3.5: `!account` reads usage from an async command handler; the real client
/// must not panic with "Cannot start a runtime from within a runtime" on a runtime worker.
#[tokio::test(flavor = "multi_thread")]
async fn the_real_client_can_be_called_from_an_async_worker() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.read(&mut [0; 1024]);
        let body = r#"{"ok":1}"#;
        let head = format!(
            "HTTP/1.1 200 OK
Content-Length: {}

",
            body.len()
        );
        conn.write_all((head + body).as_bytes()).unwrap();
    });
    let http = ReqwestUsageHttp {
        client: reqwest::Client::new(),
        rt: tokio::runtime::Handle::current(),
        deadline: usage::HTTP_DEADLINE,
    };
    let reply = http.get(&url, &[]);
    assert_eq!((reply.status, reply.body), (200, Some(json!({"ok": 1}))));
}

// ── 2026-10-26 hang: the lock is never held over HTTP ─────────────────

/// An HTTP fake that parks inside `get` until the test releases it.
struct ParkedHttp {
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl UsageHttp for ParkedHttp {
    fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
        if let Some(tx) = self.entered.lock().unwrap().take() {
            tx.send(()).unwrap();
        }
        let _ = self.release.lock().unwrap().recv();
        HttpReply {
            status: 200,
            body: Some(payload()),
            headers: Vec::new(),
        }
    }
}

/// Incident 2026-10-26 (docs/claude-accounts.md): warmup held the fetcher lock across a stuck
/// HTTP call and a job's `record_turn` waited on it forever. Every other caller must get an
/// answer while one fetch is in flight.
#[test]
fn callers_do_not_wait_on_an_in_flight_fetch() {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let tmp = tempfile::tempdir().unwrap();
    let (entered_tx, entered) = channel();
    let (release, release_rx) = channel();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let fetcher = Arc::new(UsageFetcher::new(
        Arc::new(ParkedHttp {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        }),
        conn,
        Arc::new(|| 1_000.0),
    ));
    let first = {
        let f = fetcher.clone();
        std::thread::spawn(move || f.fetch("tok"))
    };
    entered.recv_timeout(Duration::from_secs(5)).unwrap();

    let (done_tx, done) = channel();
    let f = fetcher.clone();
    std::thread::spawn(move || {
        let recorded = f.record_turn(
            "tok",
            &json!({"five_hour": window(20.0, "2026-10-26T10:00:00Z")}),
            1.0,
        );
        let known = f.last_known("tok").0;
        let second = f.fetch_with("tok", true);
        done_tx.send((recorded, known, second)).unwrap();
    });
    let (recorded, known, second) = done
        .recv_timeout(Duration::from_secs(5))
        .expect("a caller blocked behind the in-flight fetch");
    assert!(recorded);
    assert_eq!(
        known,
        Some(json!({"five_hour": window(20.0, "2026-10-26T10:00:00Z")}))
    );
    // The duplicate call answers the last known payload instead of a second request.
    assert_eq!(
        second,
        Ok(json!({"five_hour": window(20.0, "2026-10-26T10:00:00Z")}))
    );

    release.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok(payload()));
}

/// A duplicate call with nothing cached yet fails fast (status 0) instead of waiting.
#[test]
fn in_flight_duplicate_without_cache_fails_fast() {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let tmp = tempfile::tempdir().unwrap();
    let (entered_tx, entered) = channel();
    let (release, release_rx) = channel();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let fetcher = Arc::new(UsageFetcher::new(
        Arc::new(ParkedHttp {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        }),
        conn,
        Arc::new(|| 1_000.0),
    ));
    let first = {
        let f = fetcher.clone();
        std::thread::spawn(move || f.fetch("tok"))
    };
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let (tx, rx) = channel();
    let f = fetcher.clone();
    std::thread::spawn(move || tx.send(f.fetch("tok")).unwrap());
    let err = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap_err();
    assert_eq!((err.status, err.stale), (0, None));
    release.send(()).unwrap();
    first.join().unwrap().unwrap();
}

/// The real client gives up at its own deadline even when no runtime worker can poll IO or
/// timers (the 2026-10-26 hang: every worker parked or blocked, `HTTP_TIMEOUT` never fired).
#[test]
fn the_real_client_has_a_deadline_when_the_runtime_is_stuck() {
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (busy_tx, busy) = std::sync::mpsc::channel();
    // The only worker is blocked: nothing drives IO or timers.
    rt.spawn(async move {
        busy_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(4));
    });
    busy.recv().unwrap();
    let http = ReqwestUsageHttp {
        client: reqwest::Client::new(),
        rt: rt.handle().clone(),
        deadline: Duration::from_millis(300),
    };
    let started = Instant::now();
    let reply = http.get(&url, &[]);
    assert_eq!(reply.status, 0);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    drop(listener);
    rt.shutdown_background();
}
