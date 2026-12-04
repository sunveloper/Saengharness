//! Per-call and per-tool telemetry of a harness turn: the extra `SAENGHARNESS_USAGE` keys and the
//! `SAENGHARNESS_EFFICIENCY` lines as `call_usage` / `tool_usage` rows next to `turn_usage`
//! (docs/token-usage.md "Per-call and per-tool rows", docs/designs/token-efficiency.md L6).

use rusqlite::params;
use serde_json::Value;

use crate::harness::USAGE_MARK;
use crate::turn_usage::Ledger;

/// One harness stderr line per tool result; the owner never sees it (`harness::stderr_diagnostics`).
pub const EFFICIENCY_MARK: &str = "SAENGHARNESS_EFFICIENCY ";

pub const CALL_SCHEMA: &str = "CREATE TABLE call_usage (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    job_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    input INTEGER,
    output INTEGER,
    cache_hit INTEGER,
    cache_write INTEGER,
    schema_tokens INTEGER,
    estimate INTEGER,
    prefix_break TEXT
);
CREATE INDEX call_usage_ts ON call_usage (ts);";

pub const TOOL_SCHEMA: &str = "CREATE TABLE tool_usage (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    job_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    tool TEXT NOT NULL,
    class TEXT,
    raw INTEGER NOT NULL,
    sent INTEGER NOT NULL,
    stages TEXT NOT NULL,
    stashed INTEGER NOT NULL
);
CREATE INDEX tool_usage_ts ON tool_usage (ts);";

/// One `SAENGHARNESS_USAGE` line (one LLM call). `seq` = order among the turn's parsed lines of
/// both kinds; every counter is `None` when the line lacked the key (old harness).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Call {
    pub seq: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_hit: Option<u64>,
    pub cache_write: Option<u64>,
    pub schema_tokens: Option<u64>,
    pub estimate: Option<u64>,
    /// Why the prompt prefix changed, e.g. `compaction:context_limit+trim_images`.
    pub prefix_break: Option<String>,
}

/// One `SAENGHARNESS_EFFICIENCY` line (one tool result). `class` is absent until the harness sets it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tool {
    pub seq: u64,
    pub tool: String,
    pub class: Option<String>,
    pub raw: u64,
    pub sent: u64,
    pub stages: Vec<String>,
    pub stashed: bool,
}

/// A turn's parsed lines, each kind in stderr order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub calls: Vec<Call>,
    pub tools: Vec<Tool>,
}

/// A stored `call_usage` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRow {
    pub ts: i64,
    pub channel_id: u64,
    pub job_id: String,
    pub call: Call,
}

/// A stored `tool_usage` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRow {
    pub ts: i64,
    pub channel_id: u64,
    pub job_id: String,
    pub tool: Tool,
}

fn warn(kind: &str, line: &str, err: &str) {
    tracing::warn!(
        op = "efficiency.parse",
        kind,
        err,
        len = line.len(),
        line = %line.chars().take(120).collect::<String>(),
        "efficiency: line skipped"
    );
}

/// Parses every `SAENGHARNESS_USAGE` / `SAENGHARNESS_EFFICIENCY` line of a turn's stderr. Unknown and
/// missing keys are fine; a line that is not a JSON object (or a tool line without `tool`) is
/// skipped with a WARN and takes no `seq`. Never fails.
pub fn parse(stderr: &str) -> Lines {
    let mut out = Lines::default();
    let mut seq = 0u64;
    for line in stderr.lines().map(str::trim) {
        let (kind, json) = if let Some(j) = line.strip_prefix(USAGE_MARK) {
            ("usage", j)
        } else if let Some(j) = line.strip_prefix(EFFICIENCY_MARK) {
            ("tool", j)
        } else {
            continue;
        };
        let v = match serde_json::from_str::<Value>(json) {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                warn(kind, line, "not a JSON object");
                continue;
            }
            Err(e) => {
                warn(kind, line, &e.to_string());
                continue;
            }
        };
        let n = |k: &str| v.get(k).and_then(Value::as_u64);
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        if kind == "usage" {
            out.calls.push(Call {
                seq,
                input: n("input"),
                output: n("output"),
                cache_hit: n("cache_hit"),
                cache_write: n("cache_write"),
                schema_tokens: n("schema_tokens"),
                estimate: n("estimate"),
                prefix_break: s("prefix_break"),
            });
        } else {
            let Some(tool) = s("tool") else {
                warn(kind, line, "missing tool");
                continue;
            };
            out.tools.push(Tool {
                seq,
                tool,
                class: s("class"),
                raw: n("raw").unwrap_or(0),
                sent: n("sent").unwrap_or(0),
                stages: v
                    .get("stages")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(), // silent-ok: stages is optional, absent = none
                stashed: v.get("stashed").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        seq += 1;
    }
    out
}

impl Ledger {
    /// Writes the turn's rows with the turn's `ts`, thread and job (the `turn_usage` row's). A
    /// failed write is an ERROR and never fails the turn.
    pub fn record_lines(&self, ts: i64, channel_id: u64, job_id: &str, lines: &Lines) {
        let fail = |table: &str, err: rusqlite::Error| {
            tracing::error!(
                op = "efficiency.ledger",
                table,
                job = job_id,
                channel = channel_id,
                err = %err,
                "efficiency: rows not saved; turn goes on"
            );
        };
        let conn = self.db.conn();
        let calls = || -> rusqlite::Result<()> {
            let tx = conn.unchecked_transaction()?;
            for c in &lines.calls {
                tx.execute(
                    "INSERT INTO call_usage (ts, channel_id, job_id, seq, input, output, cache_hit,
                        cache_write, schema_tokens, estimate, prefix_break)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        ts,
                        channel_id as i64,
                        job_id,
                        c.seq as i64,
                        c.input.map(|v| v as i64),
                        c.output.map(|v| v as i64),
                        c.cache_hit.map(|v| v as i64),
                        c.cache_write.map(|v| v as i64),
                        c.schema_tokens.map(|v| v as i64),
                        c.estimate.map(|v| v as i64),
                        c.prefix_break,
                    ],
                )?;
            }
            tx.commit()
        };
        let tools = || -> rusqlite::Result<()> {
            let tx = conn.unchecked_transaction()?;
            for t in &lines.tools {
                tx.execute(
                    "INSERT INTO tool_usage (ts, channel_id, job_id, seq, tool, class, raw, sent,
                        stages, stashed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        ts,
                        channel_id as i64,
                        job_id,
                        t.seq as i64,
                        t.tool,
                        t.class,
                        t.raw as i64,
                        t.sent as i64,
                        serde_json::to_string(&t.stages).unwrap_or_default(), // silent-ok: Vec<String> always serializes
                        t.stashed,
                    ],
                )?;
            }
            tx.commit()
        };
        if let Err(e) = calls() {
            fail("call_usage", e);
        }
        if let Err(e) = tools() {
            fail("tool_usage", e);
        }
    }

    /// `call_usage` rows with `ts >= since`, oldest first; a failed read is an ERROR and no rows.
    pub fn call_rows(&self, since: i64) -> Vec<CallRow> {
        let conn = self.db.conn();
        let query = || -> rusqlite::Result<Vec<CallRow>> {
            let mut stmt = conn.prepare(
                "SELECT ts, channel_id, job_id, seq, input, output, cache_hit, cache_write,
                        schema_tokens, estimate, prefix_break
                 FROM call_usage WHERE ts >= ?1 ORDER BY ts, id",
            )?;
            stmt.query_map(params![since], |r| {
                let o = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.map(|v| v as u64));
                Ok(CallRow {
                    ts: r.get(0)?,
                    channel_id: r.get::<_, i64>(1)? as u64,
                    job_id: r.get(2)?,
                    call: Call {
                        seq: r.get::<_, i64>(3)? as u64,
                        input: o(4)?,
                        output: o(5)?,
                        cache_hit: o(6)?,
                        cache_write: o(7)?,
                        schema_tokens: o(8)?,
                        estimate: o(9)?,
                        prefix_break: r.get(10)?,
                    },
                })
            })?
            .collect()
        };
        query().unwrap_or_else(|err| {
            tracing::error!(op = "efficiency.ledger", table = "call_usage", %err, "efficiency: read failed");
            Vec::new()
        })
    }

    /// `tool_usage` rows with `ts >= since`, oldest first; a failed read is an ERROR and no rows.
    pub fn tool_rows(&self, since: i64) -> Vec<ToolRow> {
        let conn = self.db.conn();
        let query = || -> rusqlite::Result<Vec<ToolRow>> {
            let mut stmt = conn.prepare(
                "SELECT ts, channel_id, job_id, seq, tool, class, raw, sent, stages, stashed
                 FROM tool_usage WHERE ts >= ?1 ORDER BY ts, id",
            )?;
            stmt.query_map(params![since], |r| {
                let stages: String = r.get(8)?;
                Ok(ToolRow {
                    ts: r.get(0)?,
                    channel_id: r.get::<_, i64>(1)? as u64,
                    job_id: r.get(2)?,
                    tool: Tool {
                        seq: r.get::<_, i64>(3)? as u64,
                        tool: r.get(4)?,
                        class: r.get(5)?,
                        raw: r.get::<_, i64>(6)? as u64,
                        sent: r.get::<_, i64>(7)? as u64,
                        stages: serde_json::from_str(&stages).unwrap_or_default(), // silent-ok: written by record_lines as a string array
                        stashed: r.get(9)?,
                    },
                })
            })?
            .collect()
        };
        query().unwrap_or_else(|err| {
            tracing::error!(op = "efficiency.ledger", table = "tool_usage", %err, "efficiency: read failed");
            Vec::new()
        })
    }
}
