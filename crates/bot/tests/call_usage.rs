//! `call_usage`: the harness `SAENGHARNESS_USAGE` per-call fields and `SAENGHARNESS_EFFICIENCY` per-tool
//! lines as `call_usage` / `tool_usage` rows (docs/token-usage.md "Per-call and per-tool rows").

use bot::call_usage::{Call, Tool, parse};
use bot::turn_usage::Ledger;
use common::usage::pricing::PricingMap;

/// Old usage shape, a live line, a tool line without `class`, the new usage shape, a malformed
/// tool line, a tool line with `class` and an unknown key, a non-object line, an unrelated line.
const STDERR: &str = "[t] [harness:info] start\r\n\
SAENGHARNESS_USAGE {\"input\":100,\"output\":5,\"cache_hit\":40}\n\
SAENGHARNESS_USAGE_LIVE {\"output\":9}\n\
SAENGHARNESS_EFFICIENCY {\"tool\":\"read_files\",\"raw\":50,\"sent\":50,\"stages\":[]}\n\
SAENGHARNESS_USAGE {\"input\":300,\"output\":7,\"tok_per_s\":41.5,\"prompt_n\":300,\"cache_hit\":250,\"cache_write\":10,\"schema_tokens\":1800,\"estimate\":2100,\"prefix_break\":\"compaction:context_limit+trim_images\",\"future\":true}\n\
SAENGHARNESS_EFFICIENCY {broken\n\
SAENGHARNESS_EFFICIENCY {\"tool\":\"run_terminal_command\",\"class\":\"exec\",\"raw\":900,\"sent\":120,\"stages\":[\"normalize\",\"elide\"],\"stashed\":true,\"future\":1}\n\
SAENGHARNESS_EFFICIENCY [1]\n\
panic: kaboom";

#[test]
fn parse_reads_old_and_new_usage_and_efficiency_lines_and_skips_bad_ones() {
    let lines = parse(STDERR);
    assert_eq!(
        lines.calls,
        [
            Call {
                seq: 0,
                input: Some(100),
                output: Some(5),
                cache_hit: Some(40),
                ..Call::default()
            },
            Call {
                seq: 2,
                input: Some(300),
                output: Some(7),
                cache_hit: Some(250),
                cache_write: Some(10),
                schema_tokens: Some(1800),
                estimate: Some(2100),
                prefix_break: Some("compaction:context_limit+trim_images".into()),
            },
        ]
    );
    assert_eq!(
        lines.tools,
        [
            Tool {
                seq: 1,
                tool: "read_files".into(),
                class: None,
                raw: 50,
                sent: 50,
                stages: vec![],
                stashed: false,
            },
            Tool {
                seq: 3,
                tool: "run_terminal_command".into(),
                class: Some("exec".into()),
                raw: 900,
                sent: 120,
                stages: vec!["normalize".into(), "elide".into()],
                stashed: true,
            },
        ],
        "the broken, the non-object and the unrelated line add no row and take no seq"
    );
    assert!(parse("").calls.is_empty() && parse("noise\n").tools.is_empty());
}

#[test]
fn rows_round_trip_with_the_turns_ts_channel_and_job() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let ledger = Ledger::new(db, PricingMap::default());
    ledger.record_lines(1_000, 7, "j-1", &parse(STDERR));
    ledger.record_lines(2_000, 8, "j-2", &parse("SAENGHARNESS_USAGE {\"input\":1}"));

    let calls = ledger.call_rows(0);
    assert_eq!(calls.len(), 3, "{calls:#?}");
    let c = &calls[1];
    assert_eq!((c.ts, c.channel_id, c.job_id.as_str()), (1_000, 7, "j-1"));
    assert_eq!(
        (
            c.call.seq,
            c.call.input,
            c.call.cache_write,
            c.call.estimate
        ),
        (2, Some(300), Some(10), Some(2100))
    );
    assert_eq!(
        c.call.prefix_break.as_deref(),
        Some("compaction:context_limit+trim_images")
    );
    assert_eq!(
        calls[0].call.output.zip(calls[0].call.schema_tokens),
        None,
        "an absent key stays NULL"
    );
    assert_eq!(ledger.call_rows(1_500).len(), 1, "since filters on ts");

    let tools = ledger.tool_rows(0);
    assert_eq!(tools.len(), 2, "{tools:#?}");
    let t = &tools[1];
    assert_eq!((t.ts, t.channel_id, t.job_id.as_str()), (1_000, 7, "j-1"));
    assert_eq!(t.tool.tool, "run_terminal_command");
    assert_eq!(t.tool.class.as_deref(), Some("exec"));
    assert_eq!((t.tool.raw, t.tool.sent, t.tool.stashed), (900, 120, true));
    assert_eq!(t.tool.stages, ["normalize", "elide"]);
    assert_eq!(tools[0].tool.class, None);
    assert!(tools[0].tool.stages.is_empty() && !tools[0].tool.stashed);
}
