//! One backend turn's token usage, normalized from what claude / agy / harness report
//! ([token-usage](../../../docs/token-usage.md)). `tokens.input` = uncached input; `output`
//! includes reasoning; `reasoning` is informational.

use common::store::Db;

use common::usage::cost::{Tokens, cost_usd};
use common::usage::pricing::PricingMap;
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::claude::stream::ClaudeResult;

/// One row per backend turn (`Backends::run_on`); refused turns never run, so never land here.
pub const SCHEMA: &str = "CREATE TABLE turn_usage (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    job_id TEXT NOT NULL,
    backend TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    account TEXT,
    repo TEXT,
    input INTEGER NOT NULL,
    output INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    cache_write_5m INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    reasoning INTEGER NOT NULL,
    calls INTEGER NOT NULL,
    cost_usd REAL,
    ms INTEGER NOT NULL,
    status TEXT NOT NULL
);
CREATE INDEX turn_usage_ts ON turn_usage (ts);";

/// One `turn_usage` row. `channel_id` = the thread; `account` = masked label (claude only);
/// `repo` = the memory project key; `cost_usd` `None` = unpriced model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub ts: i64,
    pub channel_id: u64,
    pub job_id: String,
    pub backend: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    pub repo: Option<String>,
    pub tokens: Tokens,
    pub reasoning: u64,
    pub calls: u64,
    pub cost_usd: Option<f64>,
    pub ms: u64,
    /// `ok` / `error`.
    pub status: String,
}

impl Row {
    /// The experience / `registry_turns` `tokens` record (`turn_token_record`): billed = every
    /// counted token; a turn that reported nothing (`calls` 0) carries no counters.
    pub fn token_record(&self) -> Value {
        let t = &self.tokens;
        let cache_write = t.cache_write_5m + t.cache_write_1h;
        let raw = (self.calls > 0).then(|| {
            serde_json::json!({
                "input_tokens": t.input,
                "cache_read_tokens": t.cache_read,
                "cache_write_tokens": cache_write,
            })
        });
        let billed = t.input + t.output + t.cache_read + cache_write;
        crate::claude::usage::turn_token_record(None, billed as i64, raw.as_ref())
    }
}

/// The `turn_usage` store plus the prices turns are costed at (config overrides, then embedded).
pub struct Ledger {
    pub(crate) db: Db,
    prices: PricingMap,
}

impl Ledger {
    pub fn new(conn: Connection, prices: PricingMap) -> Self {
        Self {
            db: Db::new(conn),
            prices,
        }
    }

    pub fn prices(&self) -> &PricingMap {
        &self.prices
    }

    /// A lost write is a WARN: counting never fails a turn.
    pub fn record(&self, row: &Row) {
        let conn = self.db.conn();
        let t = &row.tokens;
        if let Err(error) = conn.execute(
            "INSERT INTO turn_usage (ts, channel_id, job_id, backend, model, effort, account, repo,
                input, output, cache_read, cache_write_5m, cache_write_1h, reasoning, calls,
                cost_usd, ms, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                row.ts,
                row.channel_id as i64,
                row.job_id,
                row.backend,
                row.model,
                row.effort,
                row.account,
                row.repo,
                t.input as i64,
                t.output as i64,
                t.cache_read as i64,
                t.cache_write_5m as i64,
                t.cache_write_1h as i64,
                row.reasoning as i64,
                row.calls as i64,
                row.cost_usd,
                row.ms as i64,
                row.status,
            ],
        ) {
            tracing::warn!(
                backend = %row.backend,
                channel = row.channel_id,
                job = %row.job_id,
                %error,
                "turn-usage: row not saved"
            );
        }
    }

    /// USD of the thread's priced harness turns so far (every profile, cc at the API-equivalent
    /// price, owner 2026-10-26); unpriced turns add nothing; a failed read is a WARN and 0.
    pub fn thread_cost(&self, channel_id: u64) -> f64 {
        let conn = self.db.conn();
        conn.query_row(
            "SELECT COALESCE(SUM(cost_usd), 0) FROM turn_usage
             WHERE channel_id = ?1 AND (backend = 'anvil' OR backend LIKE 'anvil:%')",
            params![channel_id as i64],
            |r| r.get(0),
        )
        .unwrap_or_else(|error| {
            tracing::warn!(channel = channel_id, %error, "turn-usage: thread cost read failed");
            0.0
        })
    }

    /// Rows with `ts >= since`, oldest first; a failed read is a WARN and no rows.
    pub fn rows(&self, since: i64) -> Vec<Row> {
        let conn = self.db.conn();
        let query = |conn: &Connection| -> rusqlite::Result<Vec<Row>> {
            let mut stmt = conn.prepare(
                "SELECT ts, channel_id, job_id, backend, model, effort, account, repo, input,
                        output, cache_read, cache_write_5m, cache_write_1h, reasoning, calls,
                        cost_usd, ms, status
                 FROM turn_usage WHERE ts >= ?1 ORDER BY ts, id",
            )?;
            stmt.query_map(params![since], |r| {
                let n = |i: usize| r.get::<_, i64>(i).map(|v| v as u64);
                Ok(Row {
                    ts: r.get(0)?,
                    channel_id: n(1)?,
                    job_id: r.get(2)?,
                    backend: r.get(3)?,
                    model: r.get(4)?,
                    effort: r.get(5)?,
                    account: r.get(6)?,
                    repo: r.get(7)?,
                    tokens: Tokens {
                        input: n(8)?,
                        output: n(9)?,
                        cache_read: n(10)?,
                        cache_write_5m: n(11)?,
                        cache_write_1h: n(12)?,
                    },
                    reasoning: n(13)?,
                    calls: n(14)?,
                    cost_usd: r.get(15)?,
                    ms: n(16)?,
                    status: r.get(17)?,
                })
            })?
            .collect()
        };
        query(&conn).unwrap_or_else(|error| {
            tracing::warn!(%error, "turn-usage: read failed");
            Vec::new()
        })
    }
}

/// One turn's token buckets and USD for the job summary card (harness).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TurnStats {
    pub tokens: Tokens,
    /// (turn, thread total) in USD; `None` = unpriced model or no ledger.
    pub cost: Option<(f64, f64)>,
}

/// `$0.0004` under $1 (a DeepSeek turn is often under $0.001), `$3.46` from $1: the job summary
/// and `!tokens here` share it.
pub fn usd(v: f64) -> String {
    if v < 1.0 {
        format!("${v:.4}")
    } else {
        format!("${v:.2}")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnUsage {
    /// The model the backend reported (claude `modelUsage`); `None` = the caller's pick.
    pub model: Option<String>,
    pub tokens: Tokens,
    pub reasoning: u64,
    /// LLM calls in the turn (harness: one per marker; claude / agy: 1).
    pub calls: u64,
    /// The backend's own price for the turn (claude `total_cost_usd`).
    pub reported_cost: Option<f64>,
    /// Harness per-call / per-tool lines for `call_usage` / `tool_usage`; empty = none to write
    /// (other backends, or `[efficiency] ledger` off).
    pub lines: crate::call_usage::Lines,
}

impl TurnUsage {
    /// claude `result.usage`: `input_tokens` is already uncached; `cache_creation` holds the
    /// 5m / 1h split, else `cache_creation_input_tokens` counts as 5m (ccusage).
    pub fn from_claude(result: &ClaudeResult) -> Self {
        let usage = result.usage.as_ref().unwrap_or(&Value::Null);
        let n = |p: &str| usage.pointer(p).and_then(Value::as_u64).unwrap_or(0);
        let (write_5m, write_1h) = if usage.get("cache_creation").is_some_and(Value::is_object) {
            (
                n("/cache_creation/ephemeral_5m_input_tokens"),
                n("/cache_creation/ephemeral_1h_input_tokens"),
            )
        } else {
            (n("/cache_creation_input_tokens"), 0)
        };
        Self {
            model: result.model.clone(),
            tokens: Tokens {
                input: n("/input_tokens"),
                output: n("/output_tokens"),
                cache_read: n("/cache_read_input_tokens"),
                cache_write_5m: write_5m,
                cache_write_1h: write_1h,
            },
            reasoning: n("/output_tokens_details/thinking_tokens"),
            calls: 1,
            reported_cost: result.cost_usd,
            ..Self::default()
        }
    }

    /// agy: `input_tokens` includes `cache_read_tokens` and `output_tokens` excludes
    /// `thinking_tokens` (Gemini counting; inferred, the fixture has neither).
    pub fn from_agy(u: &crate::agy::stream::Usage) -> Self {
        Self {
            tokens: Tokens {
                input: u.input_tokens.saturating_sub(u.cache_read_tokens),
                output: u.output_tokens + u.thinking_tokens,
                cache_read: u.cache_read_tokens,
                ..Tokens::default()
            },
            reasoning: u.thinking_tokens,
            calls: 1,
            ..Self::default()
        }
    }

    /// harness markers: `input` = prompt tokens including `cache_hit` and `cache_write`
    /// (OpenAI / DeepSeek / the cc endpoint); a write counts as a 5m write (cc_api sets no ttl).
    pub fn from_harness(u: &crate::harness::Usage) -> Self {
        Self {
            tokens: Tokens {
                input: u.input.saturating_sub(u.cache_hit + u.cache_write),
                output: u.output,
                cache_read: u.cache_hit,
                cache_write_5m: u.cache_write,
                ..Tokens::default()
            },
            calls: u.calls,
            ..Self::default()
        }
    }

    /// USD: the backend's own figure, else `tokens` at `prices.price_for(provider, model)`
    /// (`provider` = the harness profile's, `None` elsewhere); `None` = no model or an unpriced one.
    pub fn cost(
        &self,
        prices: &PricingMap,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Option<f64> {
        if self.reported_cost.is_some() {
            return self.reported_cost;
        }
        prices
            .price_for(provider, model?)
            .map(|pricing| cost_usd(&self.tokens, &pricing))
    }
}
