//! `usage_report`: the `!tokens` / `diag tokens` flag parser and ledger aggregation
//! (docs/token-usage.md "Report").

use bot::turn_usage::Row;
use bot::usage_report::{Group, Query, parse, report};
use chrono::{Local, TimeZone};
use common::usage::cost::Tokens;

fn at(y: i32, m: u32, d: u32, h: u32) -> i64 {
    Local
        .with_ymd_and_hms(y, m, d, h, 0, 0)
        .unwrap()
        .timestamp()
}

fn now() -> chrono::DateTime<Local> {
    Local.with_ymd_and_hms(2026, 10, 26, 15, 0, 0).unwrap()
}

fn row(ts: i64, backend: &str, model: &str, effort: Option<&str>, channel: u64) -> Row {
    Row {
        ts,
        channel_id: channel,
        job_id: format!("j{ts}"),
        backend: backend.into(),
        model: Some(model.into()),
        effort: effort.map(Into::into),
        repo: Some("saengharness".into()),
        tokens: Tokens {
            input: 10,
            output: 20,
            cache_read: 100,
            cache_write_5m: 5,
            cache_write_1h: 1,
        },
        calls: 2,
        cost_usd: Some(0.5),
        status: "ok".into(),
        ..Row::default()
    }
}

fn rows() -> Vec<Row> {
    vec![
        row(at(2026, 10, 20, 9), "claude", "claude-haiku-5-5", None, 1),
        row(
            at(2026, 10, 25, 9),
            "anvil",
            "deepseek-v4-flash",
            Some("high"),
            2,
        ),
        row(
            at(2026, 10, 26, 9),
            "claude",
            "claude-opus-5-5",
            Some("max"),
            1,
        ),
        Row {
            cost_usd: None,
            status: "error".into(),
            ..row(at(2026, 10, 26, 10), "anvil", "local-llama", None, 2)
        },
    ]
}

#[test]
fn no_flags_is_the_last_7_days_grouped_by_day() {
    let q = parse("", now(), None).unwrap();
    assert_eq!(q.since, at(2026, 10, 20, 0));
    assert_eq!(q.until, None);
    assert_eq!(q.by, vec![Group::Day]);
}

#[test]
fn flags_parse_into_filters_and_groups() {
    let q = parse(
        "--since 2026-10-01 --until 2026-10-25 --backend claude --model haiku --effort high \
         --thread 42 --repo saengharness --account a1 --status ok --by backend,model,effort",
        now(),
        None,
    )
    .unwrap();
    assert_eq!(q.since, at(2026, 10, 1, 0));
    assert_eq!(
        q.until,
        Some(at(2026, 10, 26, 0)),
        "until is the end of that day"
    );
    assert_eq!(q.backend.as_deref(), Some("claude"));
    assert_eq!(q.model.as_deref(), Some("haiku"));
    assert_eq!(q.effort.as_deref(), Some("high"));
    assert_eq!(q.thread, Some(42));
    assert_eq!(q.repo.as_deref(), Some("saengharness"));
    assert_eq!(q.account.as_deref(), Some("a1"));
    assert_eq!(q.status.as_deref(), Some("ok"));
    assert_eq!(q.by, vec![Group::Backend, Group::Model, Group::Effort]);
    assert_eq!(
        parse("--since today", now(), None).unwrap().since,
        at(2026, 10, 26, 0)
    );
    assert_eq!(
        parse("--since 30d", now(), None).unwrap().since,
        at(2026, 9, 27, 0)
    );
}

#[test]
fn here_is_the_calling_thread_and_needs_one() {
    assert_eq!(parse("here", now(), Some(7)).unwrap().thread, Some(7));
    let err = parse("here", now(), None).unwrap_err();
    assert!(err.contains("here"), "{err}");
}

#[test]
fn bad_flags_are_refused_with_the_reason() {
    for (args, needle) in [
        ("--since yesterday", "--since"),
        ("--by colour", "colour"),
        ("--thread abc", "--thread"),
        ("--backend", "--backend"),
        ("--frobnicate 1", "--frobnicate"),
    ] {
        let err = parse(args, now(), None).unwrap_err();
        assert!(err.contains(needle), "{args}: {err}");
    }
}

#[test]
fn report_filters_then_sums_per_group_with_a_total() {
    let mut q: Query = parse("--by backend", now(), None).unwrap();
    let r = report(&rows(), &q);
    let keys: Vec<_> = r.lines.iter().map(|l| l.key.join(" ")).collect();
    assert_eq!(keys, ["anvil", "claude"]);
    let anvil = &r.lines[0];
    assert_eq!((anvil.turns, anvil.calls), (2, 4));
    assert_eq!(anvil.tokens.cache_read, 200);
    assert_eq!((anvil.cost_usd, anvil.unpriced), (0.5, 1));
    assert_eq!(
        (r.total.turns, r.total.cost_usd, r.total.unpriced),
        (4, 1.5, 1)
    );

    q.model = Some("HAIKU".into());
    let r = report(&rows(), &q);
    assert_eq!(
        r.total.turns, 1,
        "model filter is a case-insensitive substring"
    );

    let q = parse("here --since today --by model,effort", now(), Some(2)).unwrap();
    let r = report(&rows(), &q);
    let keys: Vec<_> = r.lines.iter().map(|l| l.key.join(" ")).collect();
    assert_eq!(keys, ["local-llama -"], "thread + since; no effort = -");

    let q = parse("--until 2026-10-20 --since 2026-10-01", now(), None).unwrap();
    assert_eq!(
        report(&rows(), &q).total.turns,
        1,
        "until is inclusive of its day"
    );
}

#[test]
fn time_groups_use_local_day_iso_week_and_month() {
    let key = |by: &str| {
        let q = parse(&format!("--since 2026-10-01 --by {by}"), now(), None).unwrap();
        report(&rows(), &q)
            .lines
            .iter()
            .map(|l| l.key.join(" "))
            .collect::<Vec<_>>()
    };
    assert_eq!(key("day"), ["2026-10-20", "2026-10-25", "2026-10-26"]);
    assert_eq!(key("week"), ["2026-W43", "2026-W44"]);
    assert_eq!(key("month"), ["2026-10"]);
    assert_eq!(key("thread,status"), ["1 ok", "2 error", "2 ok"]);
}

/// Hit % = cache_read / (input + cache_read + both cache writes), `-` when nothing was sent
/// (U3: `turn_usage` stores fresh input for every backend, so one formula fits all).
#[test]
fn cache_hit_percent_is_the_same_for_openai_and_anthropic_style_rows() {
    use bot::turn_usage::TurnUsage;
    // The real split: 800 cached, 100 written, 100 fresh of a 1000-token prompt.
    let openai = TurnUsage::from_harness(&bot::harness::Usage {
        calls: 1,
        input: 1000, // prompt_tokens includes the cached and written parts
        cache_hit: 800,
        cache_write: 100,
        ..Default::default()
    });
    let claude = TurnUsage::from_claude(&bot::claude::stream::parse_claude_result(
        r#"{"type":"result","result":"ok","usage":{"input_tokens":100,"cache_read_input_tokens":800,"cache_creation_input_tokens":100}}"#,
        "",
    ));
    let mk = |u: TurnUsage, backend: &str| Row {
        ts: at(2026, 10, 26, 9),
        backend: backend.into(),
        tokens: u.tokens,
        calls: 1,
        status: "ok".into(),
        ..Row::default()
    };
    let q = parse("--by backend", now(), None).unwrap();
    let r = report(&[mk(openai, "anvil"), mk(claude, "claude")], &q);
    let text = bot::usage_report::render(&r, &q);
    assert_eq!(r.lines[0].cache_hit_pct(), Some(80));
    assert_eq!(r.lines[1].cache_hit_pct(), Some(80));
    assert!(
        text.contains("anvil  1 turns") && text.matches("hit 80%").count() == 3,
        "{text}"
    );
    // 1h writes count in the denominator; 1 of 3 = 33%.
    let t = Tokens {
        input: 1,
        cache_read: 1,
        cache_write_1h: 1,
        ..Tokens::default()
    };
    let one = |tokens| Row {
        tokens,
        ..row(at(2026, 10, 26, 9), "claude", "m", None, 1)
    };
    let r = report(&[one(t)], &q);
    assert_eq!(r.lines[0].cache_hit_pct(), Some(33));
    let r = report(&[one(Tokens::default())], &q);
    assert_eq!(r.lines[0].cache_hit_pct(), None);
    assert!(
        bot::usage_report::render(&r, &q).contains("hit -"),
        "zero denominator"
    );
}

/// `--split` groups turns before /
/// from a local day, means are per turn and skip turns with no token record (`calls` 0).
#[test]
fn split_groups_before_and_after_with_per_turn_means() {
    let t = |input: u64, cache_read: u64| Tokens {
        input,
        cache_read,
        ..Tokens::default()
    };
    let rec = |ts: i64, backend: &str, tokens: Tokens, calls: u64| Row {
        ts,
        backend: backend.into(),
        tokens,
        calls,
        status: "ok".into(),
        ..Row::default()
    };
    let rows = vec![
        rec(at(2026, 10, 20, 9), "claude", t(1000, 5000), 1),
        rec(at(2026, 10, 21, 9), "claude", t(3000, 7000), 1),
        rec(at(2026, 10, 25, 9), "claude", t(500, 1000), 1),
        rec(at(2026, 10, 25, 10), "anvil", t(800, 0), 2),
        // No token record: a turn, but not averaged in as zero.
        rec(at(2026, 10, 25, 11), "claude", Tokens::default(), 0),
    ];
    let q = parse("--split 2026-10-24 --by backend", now(), None).unwrap();
    assert_eq!(
        q.by,
        vec![Group::Side, Group::Backend],
        "split adds side first"
    );
    let r = report(&rows, &q);
    let keys: Vec<_> = r.lines.iter().map(|l| l.key.join(" ")).collect();
    assert_eq!(
        keys,
        [
            "<2026-10-24 claude",
            ">=2026-10-24 anvil",
            ">=2026-10-24 claude"
        ]
    );
    let means = |l: &bot::usage_report::Line| (l.turns, l.mean_billed(), l.mean_cache_read());
    assert_eq!(means(&r.lines[0]), (2, Some(8000.0), Some(6000.0)));
    assert_eq!(means(&r.lines[1]), (1, Some(800.0), Some(0.0)));
    assert_eq!(means(&r.lines[2]), (2, Some(1500.0), Some(1000.0)));
    let text = bot::usage_report::render(&r, &q);
    assert!(text.contains("split=2026-10-24"), "{text}");
    assert!(text.contains("avg billed 8.0K cache r 6.0K"), "{text}");

    assert_eq!(parse("--since all", now(), None).unwrap().since, 0);
    let err = parse("--split soon", now(), None).unwrap_err();
    assert!(err.contains("--split"), "{err}");
}
