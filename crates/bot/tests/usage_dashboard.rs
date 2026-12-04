//! Usage dashboard (doc `docs/claude-accounts.md`).
//! Sync core only: the Discord edit/send is the caller's (M3.10), so the edit result is fed
//! back in. Fetch and clock are injected; nothing touches Discord, the network or a model.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bot::claude::usage::dashboard::{
    BAR_WIDTH, CACHE_TTL_S, DashState, EditError, FetchError, REFRESH_COOLDOWN_S, REFRESH_ID,
    RESET_ID, RefreshStep, Snapshot, UsageDashboard, components, failure_log_level, fetch_usage,
    load_state, missing_text, post_exists_text, progress_bar, refresh_click, render_embed,
    save_state,
};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::jobs::summary::{Summary, limit_bar, summary_embed};
use rusqlite::Connection;
use serde_json::{Value, json};
use twilight_model::channel::message::{Component, Embed};

const FIVE_RESET: &str = "2026-10-11T15:00:00Z";
const WEEK_RESET: &str = "2026-10-15T00:00:00+00:00";

fn payload() -> Value {
    json!({
        "five_hour": {"utilization": 30, "resets_at": FIVE_RESET},
        "seven_day": {"utilization": 80, "resets_at": WEEK_RESET},
    })
}

fn conn() -> (tempfile::TempDir, Connection) {
    let tmp = tempfile::tempdir().unwrap();
    let conn = common::store::open(&tmp.path().join("t.db"), &[bot::MIGRATIONS]).unwrap();
    (tmp, conn)
}

fn fields(embed: &Embed) -> std::collections::HashMap<String, String> {
    embed
        .fields
        .iter()
        .map(|f| (f.name.clone(), f.value.clone()))
        .collect()
}

fn text(embed: &Embed) -> String {
    serde_json::to_string(embed).unwrap()
}

type Answer = Result<(Value, Option<String>), FetchError>;

struct Env {
    clock: Arc<Mutex<f64>>,
    answer: Arc<Mutex<Answer>>,
    fetches: Arc<AtomicUsize>,
    forced: Arc<AtomicUsize>,
}

impl Env {
    fn new() -> Env {
        Env {
            clock: Arc::new(Mutex::new(1_000.0)),
            answer: Arc::new(Mutex::new(Ok((payload(), Some("max".into()))))),
            fetches: Arc::new(AtomicUsize::new(0)),
            forced: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn make(&self) -> UsageDashboard {
        let (answer, fetches, forced, clock) = (
            self.answer.clone(),
            self.fetches.clone(),
            self.forced.clone(),
            self.clock.clone(),
        );
        UsageDashboard::new(
            Box::new(move |force: bool| {
                if force {
                    forced.fetch_add(1, Ordering::SeqCst);
                }
                fetches.fetch_add(1, Ordering::SeqCst);
                answer.lock().unwrap().clone()
            }),
            Arc::new(move || *clock.lock().unwrap()),
        )
    }

    fn advance(&self, s: f64) {
        *self.clock.lock().unwrap() += s;
    }

    fn fail(&self, message: &str) {
        *self.answer.lock().unwrap() = Err(FetchError {
            message: message.into(),
            rate_limited: false,
            plan: None,
            stale: None,
            stale_at: None,
        });
    }
}

fn state(missing: bool) -> DashState {
    DashState {
        channel_id: 42,
        message_id: 7,
        missing_notified: missing,
    }
}

// ── progress bar / render ──────────────────────────────────────────

#[test]
fn progress_bar_clamps_and_rounds() {
    for (pct, filled) in [
        (0.0, 0),
        (100.0, 20),
        (50.0, 10),
        (150.0, 20),
        (-5.0, 0),
        (2.0, 0),
        (3.0, 1),
    ] {
        let bar = progress_bar(pct, BAR_WIDTH);
        assert_eq!(bar.chars().count(), BAR_WIDTH, "{pct}");
        assert_eq!(bar.matches('█').count(), filled, "{pct}");
    }
}

#[test]
fn render_shows_used_remaining_and_resets() {
    let snap = Snapshot {
        data: Some(payload()),
        plan: Some("max".into()),
        fetched_at: Some(1_760_000_000),
        error: None,
    };
    let embed = render_embed(&snap, None);
    let f = fields(&embed);
    assert_eq!(embed.title.as_deref(), Some("USAGE DASHBOARD"));
    let desc = embed.description.clone().unwrap();
    assert!(desc.contains("Claude") && desc.contains("max"));
    assert!(!desc.contains("Account:"));
    assert!(f["5-Hour Limit"].contains("Used 30%") && f["5-Hour Limit"].contains("Remaining 70%"));
    assert!(f["Weekly Limit"].contains("Used 80%") && f["Weekly Limit"].contains("Remaining 20%"));
    let resets = &f["Usage Limit Resets"];
    assert!(resets.contains("ไม่มีข้อมูลยืนยัน"));
    assert!(resets.contains("<t:1791730800:R>"), "{resets}");
    assert!(f["Last Updated"].contains("<t:1760000000:"));
    assert!(!text(&embed).contains("stale"));
}

#[test]
fn render_names_the_account_only_when_given() {
    let snap = Snapshot {
        data: Some(payload()),
        plan: Some("max".into()),
        fetched_at: Some(1),
        error: None,
    };
    let desc = render_embed(&snap, Some("a@x.com")).description.unwrap();
    assert!(desc.ends_with("\nAccount: a@x.com"), "{desc}");
}

#[test]
fn render_tolerates_missing_fields() {
    let snap = Snapshot {
        data: Some(json!({"five_hour": {"utilization": "x"}})),
        plan: None,
        fetched_at: Some(1),
        error: None,
    };
    let embed = render_embed(&snap, None);
    let f = fields(&embed);
    assert!(f["5-Hour Limit"].contains("ไม่มีข้อมูล"));
    assert!(f["Weekly Limit"].contains("ไม่มีข้อมูล"));
    assert!(embed.description.unwrap().contains("unknown"));
}

#[test]
fn render_says_no_five_hour_limit_for_a_weekly_only_plan() {
    let snap = Snapshot {
        data: Some(json!({"seven_day": {"utilization": 80, "resets_at": WEEK_RESET}})),
        plan: Some("ultra".into()),
        fetched_at: Some(1),
        error: None,
    };
    let f = fields(&render_embed(&snap, None));
    assert_eq!(f["5-Hour Limit"], "ไม่มี 5h limit");
    assert!(f["Weekly Limit"].contains("Used 80%"));
    let resets = &f["Usage Limit Resets"];
    assert!(resets.contains("5-Hour: ไม่มี 5h limit"), "{resets}");
    assert!(resets.contains("<t:1792022400:R>"), "{resets}");
}

/// Owner 2026-11-12: the usage card draws a plan's per-model weekly cap as its own field right
/// after `Weekly Limit`, read from the one `Limits.scoped` the job cards read, so from one payload
/// the dashboard and the summary card name the same model and percent; a payload without the row
/// keeps the card's four fields.
#[test]
fn render_draws_the_scoped_weekly_cap_after_weekly_and_agrees_with_the_summary_card() {
    let data: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/claude_oauth_usage_weekly_scoped.json"
    ))
    .unwrap();
    let limits = bot::claude::usage::limits(&data).unwrap();
    let (model, pct) = limits
        .scoped
        .clone()
        .expect("the recorded payload has an active row");
    let snap = Snapshot {
        data: Some(data),
        plan: Some("max".into()),
        fetched_at: Some(1),
        error: None,
    };
    let embed = render_embed(&snap, None);
    let names: Vec<_> = embed.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "5-Hour Limit",
            "Weekly Limit",
            "📊 Fable Weekly Limit",
            "Usage Limit Resets",
            "Last Updated"
        ]
    );
    let f = fields(&embed);
    assert_eq!(
        f["📊 Fable Weekly Limit"],
        format!(
            "`{}`\nUsed 72% · Remaining 28%",
            progress_bar(72.0, BAR_WIDTH)
        )
    );
    // The summary card reads the same resolver: same model, same percent.
    let summary = Summary {
        job_id: "j".into(),
        backend: "anvil".into(),
        limits: Some(limits),
        ..Default::default()
    };
    let body = summary_embed(&summary).description.unwrap_or_default();
    let line = format!("📊 {model} {} {pct}%", limit_bar(pct));
    assert!(body.contains(&line), "{body}");
    assert!(
        f["📊 Fable Weekly Limit"].contains(&format!("Used {pct}%")),
        "{}",
        f["📊 Fable Weekly Limit"]
    );
    assert_eq!((model.as_str(), pct), ("Fable", 72));
    // No scoped row: no such field.
    let plain = render_embed(
        &Snapshot {
            data: Some(payload()),
            ..snap
        },
        None,
    );
    assert_eq!(plain.fields.len(), 4, "{:?}", plain.fields);
    assert!(plain.fields.iter().all(|f| !f.name.contains("📊")));
}

#[test]
fn render_without_any_data_shows_error() {
    let snap = Snapshot {
        data: None,
        plan: None,
        fetched_at: None,
        error: Some("network down".into()),
    };
    let embed = render_embed(&snap, None);
    assert!(fields(&embed)["Last Updated"].contains("network down"));
    assert_eq!(fields(&embed)["5-Hour Limit"], "ยังไม่มีข้อมูล");
}

#[test]
fn components_have_refresh_and_disabled_reset() {
    let rows = components();
    let Component::ActionRow(row) = &rows[0] else {
        panic!("not a row")
    };
    let buttons: Vec<_> = row
        .components
        .iter()
        .map(|c| match c {
            Component::Button(b) => (b.custom_id.clone().unwrap(), b.disabled),
            _ => panic!("not a button"),
        })
        .collect();
    assert!(buttons.contains(&(REFRESH_ID.to_string(), false)));
    assert!(buttons.contains(&(RESET_ID.to_string(), true)));
    assert!(REFRESH_ID.starts_with("saengharness:"));
}

// ── state ──────────────────────────────────────────────────────────

#[test]
fn state_roundtrip() {
    let (_db, c) = conn();
    assert_eq!(load_state(&c), None);
    save_state(&c, &state(false)).unwrap();
    assert_eq!(load_state(&c), Some(state(false)));
    save_state(&c, &state(true)).unwrap();
    assert_eq!(load_state(&c), Some(state(true)));
}

// ── refresh / resume / missing ─────────────────────────────────────

#[test]
fn refresh_without_state_does_nothing() {
    let env = Env::new();
    let (_db, c) = conn();
    assert_eq!(
        env.make().begin_refresh(&c, None, false),
        RefreshStep::Done("unset")
    );
    assert_eq!(env.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn resume_after_restart_edits_saved_message() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(false)).unwrap();
    let mut dash = env.make();
    let RefreshStep::Edit {
        channel_id,
        message_id,
        embed,
    } = dash.begin_refresh(&c, None, false)
    else {
        panic!("expected an edit")
    };
    assert_eq!((channel_id, message_id), (42, 7));
    assert!(fields(&embed)["5-Hour Limit"].contains("Used 30%"));
    assert_eq!(dash.end_refresh(message_id, &embed, Ok(())), "edited");
}

#[test]
fn missing_message_notifies_once_and_never_posts() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(false)).unwrap();
    let mut dash = env.make();
    let RefreshStep::Edit {
        message_id, embed, ..
    } = dash.begin_refresh(&c, None, false)
    else {
        panic!("expected an edit")
    };
    assert_eq!(
        dash.end_refresh(message_id, &embed, Err(EditError::NotFound)),
        "missing"
    );
    let notice = missing_text(Some(5), &state(false));
    assert!(notice.starts_with("<@5> ⚠️"), "{notice}");
    assert!(notice.contains("!usagedash post"));
    dash.mark_missing_notified(&c).unwrap();
    assert!(load_state(&c).unwrap().missing_notified);
    let before = env.fetches.load(Ordering::SeqCst);
    assert_eq!(
        dash.begin_refresh(&c, None, false),
        RefreshStep::Done("missing")
    );
    // After a restart too, and no fetch for a message that is gone.
    assert_eq!(
        env.make().begin_refresh(&c, None, false),
        RefreshStep::Done("missing")
    );
    assert_eq!(env.fetches.load(Ordering::SeqCst), before);
}

#[test]
fn edit_failure_other_than_missing_is_error_and_retries() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(false)).unwrap();
    let mut dash = env.make();
    let RefreshStep::Edit {
        message_id, embed, ..
    } = dash.begin_refresh(&c, None, false)
    else {
        panic!("expected an edit")
    };
    assert_eq!(
        dash.end_refresh(message_id, &embed, Err(EditError::Other("403".into()))),
        "error"
    );
    assert!(matches!(
        dash.begin_refresh(&c, None, false),
        RefreshStep::Edit { .. }
    ));
}

#[test]
fn api_failure_keeps_stale_data_and_logs_error_once() {
    let env = Env::new();
    let mut dash = env.make();
    dash.snapshot(false);
    env.fail("HTTP 500");
    let mut snap = None;
    for _ in 0..2 {
        env.advance(CACHE_TTL_S);
        snap = Some(dash.snapshot(false));
    }
    let embed = render_embed(&snap.unwrap(), None);
    let all = text(&embed);
    assert!(all.contains("stale") && all.contains("HTTP 500"), "{all}");
    assert!(fields(&embed)["5-Hour Limit"].contains("Used 30%"));
    assert_eq!(env.fetches.load(Ordering::SeqCst), 3);
    assert_eq!(failure_log_level(false, false), tracing::Level::ERROR);
    assert_eq!(failure_log_level(true, false), tracing::Level::WARN);
}

#[test]
fn rate_limited_failure_logs_warning_not_error() {
    assert_eq!(failure_log_level(false, true), tracing::Level::WARN);
}

#[test]
fn first_failure_shows_last_known_numbers_marked_stale() {
    let env = Env::new();
    *env.answer.lock().unwrap() = Err(FetchError {
        message: "Usage API HTTP 429 (rate limited, retry in 300 s)".into(),
        rate_limited: true,
        plan: Some("max".into()),
        stale: Some(Box::new(payload())),
        stale_at: Some(1_700_000_000.5),
    });
    let snap = env.make().snapshot(false);
    assert_eq!(snap.data, Some(payload()));
    assert_eq!(snap.plan.as_deref(), Some("max"));
    assert_eq!(snap.fetched_at, Some(1_700_000_000));
    assert!(snap.error.unwrap().contains("429"));
}

#[test]
fn fetch_usage_error_carries_status() {
    struct Http429;
    impl UsageHttp for Http429 {
        fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
            HttpReply {
                status: 429,
                body: None,
                headers: vec![],
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let (_db, c) = conn();
    let fetcher = UsageFetcher::new(Arc::new(Http429), c, Arc::new(|| 0.0));
    let e = fetch_usage(&fetcher, d, false).unwrap_err();
    assert_eq!(e.message, "ไม่พบ Claude OAuth token");
    std::fs::write(
        dir.path().join(".credentials.json"),
        r#"{"claudeAiOauth": {"accessToken": "tok", "subscriptionType": "max"}}"#,
    )
    .unwrap();
    let e = fetch_usage(&fetcher, d, false).unwrap_err();
    assert!(
        e.message.contains("HTTP 429") && e.rate_limited,
        "{}",
        e.message
    );
}

#[test]
fn cache_hit_skips_fetch_and_unchanged_edit() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(false)).unwrap();
    let mut dash = env.make();
    let RefreshStep::Edit {
        message_id, embed, ..
    } = dash.begin_refresh(&c, None, false)
    else {
        panic!("expected an edit")
    };
    assert_eq!(dash.end_refresh(message_id, &embed, Ok(())), "edited");
    env.advance(CACHE_TTL_S - 1.0);
    assert_eq!(
        dash.begin_refresh(&c, None, false),
        RefreshStep::Done("unchanged")
    );
    assert_eq!(env.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn forced_refresh_refetches_inside_ttl() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(false)).unwrap();
    let mut dash = env.make();
    let RefreshStep::Edit {
        message_id, embed, ..
    } = dash.begin_refresh(&c, None, false)
    else {
        panic!("expected an edit")
    };
    dash.end_refresh(message_id, &embed, Ok(()));
    env.advance(5.0);
    dash.begin_refresh(&c, None, true);
    assert_eq!(env.fetches.load(Ordering::SeqCst), 2);
    assert_eq!(env.forced.load(Ordering::SeqCst), 1);
}

#[test]
fn forced_snapshot_skips_the_cache() {
    let env = Env::new();
    let mut dash = env.make();
    dash.snapshot(false);
    env.advance(5.0);
    dash.snapshot(false);
    assert_eq!(env.fetches.load(Ordering::SeqCst), 1);
    dash.snapshot(true);
    assert_eq!(env.fetches.load(Ordering::SeqCst), 2);
    assert_eq!(env.forced.load(Ordering::SeqCst), 1);
}

// ── manual refresh / post ──────────────────────────────────────────

#[test]
fn manual_refresh_cooldown() {
    let env = Env::new();
    let mut dash = env.make();
    assert_eq!(dash.claim_manual_refresh(), 0);
    env.advance(5.0);
    assert_eq!(dash.claim_manual_refresh(), REFRESH_COOLDOWN_S as u64 - 5);
    env.advance(REFRESH_COOLDOWN_S);
    assert_eq!(dash.claim_manual_refresh(), 0);
}

#[test]
fn refresh_button_rejects_non_owner() {
    let env = Env::new();
    let mut dash = env.make();
    let reply = refresh_click(Some(1), 2, Some(&mut dash)).unwrap_err();
    assert!(reply.contains("⛔"), "{reply}");
    assert_eq!(env.fetches.load(Ordering::SeqCst), 0);
    assert_eq!(
        refresh_click(Some(1), 1, None).unwrap_err(),
        "dashboard ยังไม่เริ่ม"
    );
    assert_eq!(refresh_click(Some(1), 1, Some(&mut dash)), Ok(()));
    let wait = refresh_click(Some(1), 1, Some(&mut dash)).unwrap_err();
    assert!(wait.starts_with("⏳ รออีก"), "{wait}");
}

#[test]
fn post_creates_once_then_refuses_duplicate() {
    let env = Env::new();
    let (_db, c) = conn();
    let mut dash = env.make();
    assert_eq!(dash.post_target(&c), None);
    let embed = render_embed(&dash.snapshot(false), None);
    let reply = dash.posted(&c, 42, 1000, &embed, "https://x/1000").unwrap();
    assert!(reply.starts_with("✅"));
    assert_eq!(
        load_state(&c),
        Some(DashState {
            channel_id: 42,
            message_id: 1000,
            missing_notified: false
        })
    );
    assert_eq!(dash.post_target(&c), Some((42, 1000)));
    assert!(post_exists_text("https://x/1000").contains("มีอยู่แล้ว"));
    // The posted embed is the last written one: the next cycle does not re-edit it.
    assert_eq!(
        dash.begin_refresh(&c, None, false),
        RefreshStep::Done("unchanged")
    );
}

#[test]
fn post_after_missing_reposts_and_clears_flag() {
    let env = Env::new();
    let (_db, c) = conn();
    save_state(&c, &state(true)).unwrap();
    let mut dash = env.make();
    let embed = render_embed(&dash.snapshot(false), None);
    dash.posted(&c, 42, 1001, &embed, "u").unwrap();
    assert!(!load_state(&c).unwrap().missing_notified);
}

#[test]
fn command_and_click_guards() {
    use bot::claude::usage::dashboard::{Command, click_allowed, parse_command};
    assert_eq!(
        parse_command(Some(1), 2, "!usagedash post", true),
        Command::Reply("❌ คำสั่งนี้ใช้ได้แค่เจ้าของบอท".into())
    );
    let Command::Reply(usage) = parse_command(Some(1), 1, "!usagedash", true) else {
        panic!("expected usage")
    };
    assert!(usage.starts_with("`!usagedash post`"), "{usage}");
    let Command::Reply(unset) = parse_command(Some(1), 1, "!usagedash POST", false) else {
        panic!("expected unset")
    };
    assert!(unset.contains("[saengharness]"), "{unset}");
    assert_eq!(
        parse_command(Some(1), 1, "!usagedash POST", true),
        Command::Post
    );
    assert!(click_allowed(None, 9));
    assert!(click_allowed(Some(9), 9));
    assert!(!click_allowed(Some(9), 8));
}

/// U9: with a ledger the card gets a `Tokens` field (before `Last Updated`) whose lines are the
/// `total` lines of `!tokens --since today` and `!tokens` (7 days), relabelled.
#[test]
fn tokens_field_equals_the_tokens_command_totals() {
    use bot::usage_report::{parse, render, report};
    let env = Env::new();
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Arc::new(bot::turn_usage::Ledger::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        Default::default(),
    ));
    let now = chrono::Local::now();
    for (ts, cost) in [
        (now.timestamp(), Some(0.25)),
        (now.timestamp() - 3 * 86_400, None),
    ] {
        ledger.record(&bot::turn_usage::Row {
            ts,
            channel_id: 1,
            backend: "claude".into(),
            calls: 1,
            cost_usd: cost,
            status: "ok".into(),
            ..Default::default()
        });
    }
    let total = |args: &str| {
        let q = parse(args, now, None).unwrap();
        let text = render(&report(&ledger.rows(q.since), &q), &q);
        text.lines()
            .last()
            .unwrap()
            .strip_prefix("total")
            .unwrap()
            .to_owned()
    };
    let expected = format!("Today{}\n7 days{}", total("--since today"), total(""));
    let mut dash = env.make().with_ledger(ledger.clone());
    let embed = dash.embed(false, None);
    let names: Vec<_> = embed.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "5-Hour Limit",
            "Weekly Limit",
            "Usage Limit Resets",
            "Tokens",
            "Last Updated"
        ]
    );
    assert_eq!(embed.fields[3].value, expected);
    assert!(
        expected.contains("$0.2500") && expected.ends_with("(1 unpriced)"),
        "{expected}"
    );
    // No ledger: the card is unchanged.
    let plain = env.make().embed(false, None);
    assert_eq!(plain, render_embed(&env.make().snapshot(false), None));
}
