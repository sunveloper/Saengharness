//! Live smoke (docs/smoke-checks.md, docs/token-usage.md):
//! `embedded_pricing_matches_claude_cli_cost`: a real claude CLI turn (`--model haiku`,
//! owner's default login, `--output-format json`); its `usage` (incl. the 5m/1h cache-write
//! split) priced by `common::usage` via `config::pricing` overrides, then the embedded table, lands within 1% of the CLI's own
//! `total_cost_usd`; `bot::turn_usage::TurnUsage::from_claude` of the same output keeps the
//! same tokens, the model and the CLI cost; that turn, written to a temp bot.db `Ledger`, reads
//! back through `usage_report` (`here --by model`) as one line with the same tokens and cost,
//! and through the built binary's `saengharness diag tokens --thread 7 --split <today> --by model`
//! (before / after side and per-turn means).
//! Run: `cargo test --test all smoke_turn_usage:: -- --ignored --nocapture`.

use std::process::Command;

use bot::claude::stream::parse_claude_result;
use bot::turn_usage::{Ledger, Row, TurnUsage};
use bot::usage_report;
use common::config::pricing;
use common::usage::cost::{Tokens, cost_usd};
use serde_json::Value;

#[test]
#[ignore = "live: real claude CLI turn; run with --ignored"]
fn embedded_pricing_matches_claude_cli_cost() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new("claude")
        .args([
            "-p",
            "reply with the word ok",
            "--model",
            "haiku",
            "--output-format",
            "json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    let v: Value = serde_json::from_str(&stdout).expect(&stdout);
    let u = &v["usage"];
    let n = |p: &str| u.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    let tokens = Tokens {
        input: n("/input_tokens"),
        output: n("/output_tokens"),
        cache_read: n("/cache_read_input_tokens"),
        cache_write_5m: n("/cache_creation/ephemeral_5m_input_tokens"),
        cache_write_1h: n("/cache_creation/ephemeral_1h_input_tokens"),
    };
    let models = v["modelUsage"].as_object().expect(&stdout);
    assert_eq!(models.len(), 1, "one model expected: {stdout}");
    let model = models.keys().next().unwrap();
    // Through the config overrides (`[pricing_*]` of config.example.toml), as the ledger prices.
    let pricing = pricing::defaults().unwrap().price(model).expect(model);
    let ours = cost_usd(&tokens, &pricing);
    let cli = v["total_cost_usd"].as_f64().expect(&stdout);
    println!("model {model} {tokens:?} ours {ours:.8} cli {cli:.8}");
    assert!(
        cli > 0.0 && (ours - cli).abs() / cli < 0.01,
        "ours {ours} cli {cli}"
    );
    // The bot's own capture of the same result: same tokens, model and CLI cost.
    let turn = TurnUsage::from_claude(&parse_claude_result(&stdout, ""));
    assert_eq!(turn.tokens, tokens);
    assert_eq!(turn.model.as_deref(), Some(model.as_str()));
    assert_eq!(turn.cost(&Default::default(), None, None), Some(cli));
    // The same turn through a bot.db ledger and the `!tokens` / `diag tokens` report.
    // A data dir the `diag` CLI reads too (`data/saengharness.db`).
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        "[saengharness]
data_dir = 'data'
",
    )
    .unwrap();
    let db_path = dir.path().join("data").join("saengharness.db");
    let db = common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap();
    let ledger = Ledger::new(db, Default::default());
    ledger.record(&Row {
        ts: chrono::Local::now().timestamp(),
        channel_id: 7,
        backend: "claude".into(),
        model: turn.model.clone(),
        tokens,
        calls: turn.calls,
        cost_usd: Some(cli),
        status: "ok".into(),
        ..Row::default()
    });
    let q = usage_report::parse("here --by model", chrono::Local::now(), Some(7)).unwrap();
    let r = usage_report::report(&ledger.rows(0), &q);
    println!("report {:?}", r.lines);
    assert_eq!(r.lines.len(), 1);
    assert_eq!(r.lines[0].key, std::slice::from_ref(model));
    assert_eq!(
        (r.total.tokens, r.total.cost_usd, r.total.turns),
        (tokens, cli, 1)
    );
    // The built binary's `diag tokens` reads the same row with the same flags.
    drop(ledger);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .args(["diag", "tokens", "--thread", "7", "--split", &today])
        .args(["--by", "model"])
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    println!("{text}");
    assert!(out.status.success(), "{out:?}");
    assert!(
        text.contains(&format!(">={today} {model}  1 turns")),
        "{text}"
    );
    let billed = tokens.input
        + tokens.output
        + tokens.cache_read
        + tokens.cache_write_5m
        + tokens.cache_write_1h;
    assert!(billed > 0 && text.contains("avg billed "), "{text}");
    assert!(text.contains(&format!("${cli:.4}")), "{text}");
}
