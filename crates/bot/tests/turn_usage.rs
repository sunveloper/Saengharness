//! `turn_usage`: each backend's reported usage as one `TurnUsage` (docs/token-usage.md).

use bot::agy::stream::parse_stream_result;
use bot::claude::stream::parse_claude_result;
use bot::harness::usage_totals;
use bot::turn_usage::TurnUsage;
use common::usage::cost::Tokens;
use common::usage::pricing::PricingMap;

const CLAUDE: &str = include_str!("../../../tests/fixtures/claude/stream_tool_use.jsonl");
const AGY: &str = include_str!("../../../tests/fixtures/agy/stream_turn1.txt");

#[test]
fn claude_result_keeps_cache_split_cli_cost_and_model() {
    let result = parse_claude_result(CLAUDE, "");
    assert_eq!(result.cost_usd, Some(0.00474921));
    assert_eq!(result.model.as_deref(), Some("claude-haiku-5-5"));
    let u = TurnUsage::from_claude(&result);
    assert_eq!(
        u.tokens,
        Tokens {
            input: 4,
            output: 244,
            cache_read: 57921,
            cache_write_5m: 0,
            cache_write_1h: 20238,
        }
    );
    assert_eq!((u.reasoning, u.calls), (158, 1));
    // The CLI's own figure wins over the table.
    assert_eq!(u.cost(&PricingMap::default(), None, None), Some(0.00474921));
}

#[test]
fn claude_flat_cache_write_counts_as_5m() {
    let line = r#"{"type":"result","result":"ok","usage":{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":30}}"#;
    let u = TurnUsage::from_claude(&parse_claude_result(line, ""));
    assert_eq!((u.tokens.cache_write_5m, u.tokens.cache_write_1h), (30, 0));
    assert_eq!(u.reported_cost, None);
}

#[test]
fn agy_input_excludes_cache_and_output_includes_thinking() {
    let parsed = parse_stream_result(AGY, "");
    let u = TurnUsage::from_agy(parsed.usage.as_ref().unwrap());
    assert_eq!((u.tokens.input, u.tokens.output), (17595, 1));
    let u = TurnUsage::from_agy(&bot::agy::stream::Usage {
        input_tokens: 100,
        output_tokens: 10,
        thinking_tokens: 5,
        cache_read_tokens: 40,
        total_tokens: 155,
    });
    assert_eq!(
        (u.tokens.input, u.tokens.cache_read, u.tokens.output),
        (60, 40, 15)
    );
    assert_eq!(u.reasoning, 5);
}

#[test]
fn harness_splits_cache_hits_out_of_prompt_tokens_and_prices_by_model() {
    let stderr = "SAENGHARNESS_USAGE {\"input\":1000,\"output\":10,\"cache_hit\":800}\n\
                  SAENGHARNESS_USAGE_LIVE {\"input\":9}\n\
                  SAENGHARNESS_USAGE {\"input\":500,\"output\":20}\n";
    let u = TurnUsage::from_harness(&usage_totals(stderr));
    assert_eq!(
        (
            u.tokens.input,
            u.tokens.cache_read,
            u.tokens.output,
            u.calls
        ),
        (700, 800, 30, 2)
    );
    let cost = u
        .cost(PricingMap::embedded(), None, Some("deepseek-v4-flash"))
        .unwrap();
    // deepseek-v4-flash: $0.15 in, $0.6 out, $0.003 cache read per 1M.
    let want = (700.0 * 0.15 + 30.0 * 0.6 + 800.0 * 0.003) / 1e6;
    assert!((cost - want).abs() < 1e-12, "cost {cost} want {want}");
    assert_eq!(u.cost(&PricingMap::default(), None, Some("default")), None);
    assert_eq!(u.cost(PricingMap::embedded(), None, None), None);
}

/// Owner 2026-11-21 (item 7): a harness turn whose provider reported no cache-write counter
/// keeps 0 here — the ledger is not where the figure goes missing (it is absent at the wire,
/// `common::llm::response::CallUsage::read`); what changes is that the card now says so.
#[test]
fn a_harness_turn_without_a_write_counter_keeps_zero() {
    let stderr = "SAENGHARNESS_USAGE {\"input\":1012,\"output\":100,\"cache_hit\":900}\n";
    let usage = usage_totals(stderr);
    assert_eq!(usage.calls, 1);
    let u = TurnUsage::from_harness(&usage);
    assert_eq!(
        (
            u.tokens.input,
            u.tokens.cache_read,
            u.tokens.cache_write_5m,
            u.tokens.cache_write_1h
        ),
        (112, 900, 0, 0)
    );
}

#[test]
fn harness_cache_writes_count_as_5m_writes_and_are_priced() {
    // Job 16b3d1e7 (opus on the cc endpoint): `prompt_tokens` = input + cache read + cache
    // write, the write part was dropped and never priced.
    let stderr =
        "SAENGHARNESS_USAGE {\"input\":1000,\"output\":10,\"cache_hit\":800,\"cache_write\":150}
";
    let u = TurnUsage::from_harness(&usage_totals(stderr));
    assert_eq!(
        (
            u.tokens.input,
            u.tokens.cache_read,
            u.tokens.cache_write_5m,
            u.tokens.output
        ),
        (50, 800, 150, 10)
    );
    let cost = u
        .cost(PricingMap::embedded(), None, Some("claude-opus-5-5"))
        .unwrap();
    // claude-opus-5-5: $4 in, $20 out, $5 cache write, $0.2 cache read per 1M.
    let want = (50.0 * 4.0 + 10.0 * 20.0 + 150.0 * 5.0 + 800.0 * 0.2) / 1e6;
    assert!((cost - want).abs() < 1e-12, "cost {cost} want {want}");
}

fn row(channel_id: u64, backend: &str, cost_usd: Option<f64>) -> bot::turn_usage::Row {
    bot::turn_usage::Row {
        channel_id,
        backend: backend.into(),
        cost_usd,
        status: "ok".into(),
        ..Default::default()
    }
}

#[test]
fn thread_cost_sums_this_threads_priced_harness_turns_only() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let l = bot::turn_usage::Ledger::new(db, PricingMap::default());
    assert_eq!(l.thread_cost(7), 0.0, "no turn yet");
    l.record(&row(7, "anvil", Some(0.0005)));
    l.record(&row(7, "anvil:cc", Some(0.0120)));
    l.record(&row(7, "anvil", None)); // unpriced model
    l.record(&row(7, "claude", Some(0.25))); // a claude-backend turn bills the subscription
    l.record(&row(8, "anvil", Some(1.0))); // another thread
    assert!((l.thread_cost(7) - 0.0125).abs() < 1e-12);
}

#[test]
fn usd_shows_four_decimals_under_a_dollar_else_two() {
    use bot::turn_usage::usd;
    assert_eq!(usd(0.000468594), "$0.0005");
    assert_eq!(usd(0.0), "$0.0000");
    assert_eq!(usd(0.42), "$0.4200");
    assert_eq!(usd(3.456), "$3.46");
    assert_eq!(usd(120.0), "$120.00");
}
