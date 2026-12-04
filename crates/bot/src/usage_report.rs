//! Token usage report over the `turn_usage` ledger: one flag parser and one aggregation shared by
//! `!tokens` and `saengharness diag tokens` ([token-usage](../../../docs/token-usage.md#report)).

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone};
use common::usage::cost::Tokens;

use crate::turn_usage::Row;

/// Days covered when no `--since` is given (today included).
pub const DEFAULT_DAYS: u64 = 7;

/// One grouping key of `--by`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Day,
    Week,
    Month,
    Backend,
    Model,
    Effort,
    Thread,
    Repo,
    Account,
    Status,
    /// `<YYYY-MM-DD` / `>=YYYY-MM-DD` of `Query::split` (`-` without one).
    Side,
}

impl Group {
    const ALL: [(&'static str, Group); 11] = [
        ("day", Group::Day),
        ("week", Group::Week),
        ("month", Group::Month),
        ("backend", Group::Backend),
        ("model", Group::Model),
        ("effort", Group::Effort),
        ("thread", Group::Thread),
        ("repo", Group::Repo),
        ("account", Group::Account),
        ("status", Group::Status),
        ("side", Group::Side),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, g)| *g == self)
            .map_or("", |(n, _)| n)
    }

    fn key(self, row: &Row, split: Option<i64>) -> String {
        // silent-ok: Option: a ts outside chrono's range buckets at the epoch
        let day = || Local.timestamp_opt(row.ts, 0).single().unwrap_or_default();
        let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
        match self {
            Group::Day => day().format("%Y-%m-%d").to_string(),
            Group::Week => {
                let w = day().iso_week();
                format!("{}-W{:02}", w.year(), w.week())
            }
            Group::Month => day().format("%Y-%m").to_string(),
            Group::Backend => row.backend.clone(),
            Group::Model => opt(&row.model),
            Group::Effort => opt(&row.effort),
            Group::Thread => row.channel_id.to_string(),
            Group::Repo => opt(&row.repo),
            Group::Account => opt(&row.account),
            Group::Status => row.status.clone(),
            Group::Side => split.map_or_else(
                || "-".into(),
                |at| {
                    let side = if row.ts < at { "<" } else { ">=" };
                    format!("{side}{}", day_of(at))
                },
            ),
        }
    }
}

/// Parsed flags. `since` / `until` = unix seconds, local midnights; `until` exclusive.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub since: i64,
    pub until: Option<i64>,
    pub backend: Option<String>,
    /// Case-insensitive substring (`haiku` matches `claude-haiku-5-5`).
    pub model: Option<String>,
    pub effort: Option<String>,
    pub thread: Option<u64>,
    pub repo: Option<String>,
    pub account: Option<String>,
    pub status: Option<String>,
    /// `--split`: local midnight splitting turns into `Group::Side` before / from it.
    pub split: Option<i64>,
    pub by: Vec<Group>,
}

/// The flag grammar, for usage / error replies.
pub const USAGE: &str = "[here] [--since all|today|<N>d|YYYY-MM-DD] [--until YYYY-MM-DD] [--split YYYY-MM-DD] \
[--backend B] [--model M] [--effort E] [--thread ID] [--repo R] [--account A] [--status ok|error] \
[--by day,week,month,backend,model,effort,thread,repo,account,status,side]";

/// Local `YYYY-MM-DD` of `ts` (the raw number when out of range).
fn day_of(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map_or_else(|| ts.to_string(), |t| t.format("%Y-%m-%d").to_string())
}

fn midnight(date: NaiveDate) -> i64 {
    // silent-ok: Option: 00:00:00 is always valid
    let naive = date.and_hms_opt(0, 0, 0).unwrap_or_default();
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map_or_else(|| naive.and_utc().timestamp(), |t| t.timestamp())
}

/// `today` / `<N>d` (N days, today included) / `YYYY-MM-DD` = that day's local midnight.
fn day(value: &str, today: NaiveDate) -> Option<NaiveDate> {
    if value == "today" {
        return Some(today);
    }
    if let Some(n) = value.strip_suffix('d').and_then(|n| n.parse::<u64>().ok()) {
        return today.checked_sub_days(Days::new(n.max(1) - 1));
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

/// Parses `!tokens` / `diag tokens` arguments. `here` = the calling thread (`None` = no thread,
/// e.g. the CLI). Errors name the bad flag.
pub fn parse(args: &str, now: DateTime<Local>, here: Option<u64>) -> Result<Query, String> {
    let today = now.date_naive();
    let mut q = Query {
        since: midnight(today - Days::new(DEFAULT_DAYS - 1)),
        until: None,
        backend: None,
        model: None,
        effort: None,
        thread: None,
        repo: None,
        account: None,
        status: None,
        split: None,
        by: vec![Group::Day],
    };
    let mut words = args.split_whitespace();
    while let Some(flag) = words.next() {
        if flag == "here" {
            q.thread = Some(here.ok_or("`here` works only inside a Discord thread")?);
            continue;
        }
        let value = words
            .next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| format!("{flag} needs a value"))?;
        let bad = || format!("{flag} {value}: expected {USAGE}");
        let text = || Some(value.to_string());
        match flag {
            "--since" if value == "all" => q.since = 0,
            "--since" => q.since = midnight(day(value, today).ok_or_else(bad)?),
            "--split" => q.split = Some(midnight(day(value, today).ok_or_else(bad)?)),
            "--until" => {
                let last = day(value, today).ok_or_else(bad)?;
                q.until = Some(midnight(last + Days::new(1)));
            }
            "--backend" => q.backend = text(),
            "--model" => q.model = text(),
            "--effort" => q.effort = text(),
            "--thread" => q.thread = Some(value.parse().map_err(|_| bad())?),
            "--repo" => q.repo = text(),
            "--account" => q.account = text(),
            "--status" => q.status = text(),
            "--by" => {
                q.by = value
                    .split(',')
                    .map(|k| {
                        Group::ALL
                            .iter()
                            .find(|(n, _)| *n == k)
                            .map(|(_, g)| *g)
                            .ok_or_else(|| format!("--by {k}: expected one of {USAGE}"))
                    })
                    .collect::<Result<_, _>>()?;
            }
            _ => return Err(format!("unknown flag {flag}: {USAGE}")),
        }
    }
    if q.split.is_some() && !q.by.contains(&Group::Side) {
        q.by.insert(0, Group::Side);
    }
    Ok(q)
}

/// One report line: sums of the rows sharing `key` (one value per `Query::by`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub key: Vec<String>,
    pub tokens: Tokens,
    pub reasoning: u64,
    pub calls: u64,
    pub turns: u64,
    /// Sum of priced turns; `unpriced` counts turns with no cost.
    pub cost_usd: f64,
    pub unpriced: u64,
    /// Turns with a token record (`calls` > 0): the divisor of the per-turn means.
    pub counted: u64,
}

impl Line {
    fn add(&mut self, row: &Row) {
        let (t, r) = (&mut self.tokens, &row.tokens);
        t.input += r.input;
        t.output += r.output;
        t.cache_read += r.cache_read;
        t.cache_write_5m += r.cache_write_5m;
        t.cache_write_1h += r.cache_write_1h;
        self.reasoning += row.reasoning;
        self.calls += row.calls;
        self.turns += 1;
        self.counted += u64::from(row.calls > 0);
        match row.cost_usd {
            Some(cost) => self.cost_usd += cost,
            None => self.unpriced += 1,
        }
    }
}

impl Line {
    fn mean(&self, sum: u64) -> Option<f64> {
        (self.counted > 0).then(|| sum as f64 / self.counted as f64)
    }

    /// Mean billed tokens (input + output + cache read + cache writes, as
    /// `Row::token_record`) per turn with a token record.
    pub fn mean_billed(&self) -> Option<f64> {
        let t = &self.tokens;
        self.mean(t.input + t.output + t.cache_read + t.cache_write_5m + t.cache_write_1h)
    }

    /// Cache-hit percent: cache read / (fresh input + cache read + cache writes), rounded; `None`
    /// when nothing was sent. `turn_usage` stores fresh input for every backend (U3), so one
    /// formula fits OpenAI-style and Anthropic-style rows.
    pub fn cache_hit_pct(&self) -> Option<u64> {
        let t = &self.tokens;
        let prompt = t.input + t.cache_read + t.cache_write_5m + t.cache_write_1h;
        (prompt > 0).then(|| (t.cache_read as f64 * 100.0 / prompt as f64).round() as u64)
    }

    pub fn mean_cache_read(&self) -> Option<f64> {
        self.mean(self.tokens.cache_read)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Sorted by key.
    pub lines: Vec<Line>,
    pub total: Line,
}

impl Query {
    pub fn matches(&self, row: &Row) -> bool {
        let eq = |want: &Option<String>, have: Option<&str>| {
            want.as_deref()
                .is_none_or(|w| have.is_some_and(|h| h.eq_ignore_ascii_case(w)))
        };
        row.ts >= self.since
            && self.until.is_none_or(|u| row.ts < u)
            && eq(&self.backend, Some(&row.backend))
            && self.model.as_deref().is_none_or(|m| {
                row.model
                    .as_deref()
                    .is_some_and(|h| h.to_lowercase().contains(&m.to_lowercase()))
            })
            && eq(&self.effort, row.effort.as_deref())
            && self.thread.is_none_or(|t| row.channel_id == t)
            && eq(&self.repo, row.repo.as_deref())
            && eq(&self.account, row.account.as_deref())
            && eq(&self.status, Some(&row.status))
    }
}

/// Filters `rows` by `q` and sums them per `q.by` key, plus a grand total.
pub fn report(rows: &[Row], q: &Query) -> Report {
    let mut groups: BTreeMap<Vec<String>, Line> = BTreeMap::new();
    let mut total = Line::default();
    for row in rows.iter().filter(|r| q.matches(r)) {
        let key: Vec<String> = q.by.iter().map(|g| g.key(row, q.split)).collect();
        groups
            .entry(key.clone())
            .or_insert_with(|| Line {
                key,
                ..Line::default()
            })
            .add(row);
        total.add(row);
    }
    Report {
        lines: groups.into_values().collect(),
        total,
    }
}

/// `1234` = `1.2K`, `1234567` = `1.2M`.
fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn line(label: &str, l: &Line) -> String {
    let t = &l.tokens;
    let mut s = format!(
        "{label}  {} turns  {} calls  in {}  out {}  cache r {} w {}  hit {}  ${:.4}",
        l.turns,
        l.calls,
        count(t.input),
        count(t.output),
        count(t.cache_read),
        count(t.cache_write_5m + t.cache_write_1h),
        l.cache_hit_pct().map_or("-".into(), |p| format!("{p}%")),
        l.cost_usd,
    );
    if let (Some(billed), Some(cache_read)) = (l.mean_billed(), l.mean_cache_read()) {
        s.push_str(&format!(
            "  avg billed {} cache r {}",
            count(billed.round() as u64),
            count(cache_read.round() as u64)
        ));
    }
    if l.unpriced > 0 {
        s.push_str(&format!("  ({} unpriced)", l.unpriced));
    }
    s
}

/// The usage dashboard's `Tokens` field: the `total` lines of `!tokens --since today` and
/// `!tokens` (the last [`DEFAULT_DAYS`] days), labelled `Today` / `7 days`.
pub fn dashboard_text(rows: &[Row], now: DateTime<Local>) -> String {
    let total = |args: &str, label: &str| {
        // silent-ok: Result: both flag strings are constants the parser accepts
        let q = parse(args, now, None).unwrap_or_else(|_| unreachable!("{args}"));
        line(label, &report(rows, &q).total)
    };
    format!(
        "{}
{}",
        total("--since today", "Today"),
        total("", &format!("{DEFAULT_DAYS} days"))
    )
}

/// `!tokens here`'s last line: the thread's all-time harness cost, the same number as the job
/// summary card's `Σ` (`Ledger::thread_cost`).
pub fn thread_total_line(usd: f64) -> String {
    format!(
        "\nharness thread total {} (all time)",
        crate::turn_usage::usd(usd)
    )
}

/// Plain-text report for `diag tokens` and `!tokens`: a header naming the range, filters and
/// groups, one line per group, then the total.
pub fn render(r: &Report, q: &Query) -> String {
    let day = day_of;
    let mut head = format!("tokens since {}", day(q.since));
    if let Some(until) = q.until {
        head.push_str(&format!(" until {}", day(until - 1)));
    }
    let filters = [
        ("backend", q.backend.clone()),
        ("model", q.model.clone()),
        ("effort", q.effort.clone()),
        ("thread", q.thread.map(|t| t.to_string())),
        ("repo", q.repo.clone()),
        ("account", q.account.clone()),
        ("status", q.status.clone()),
        ("split", q.split.map(day)),
    ];
    for (name, value) in filters {
        if let Some(value) = value {
            head.push_str(&format!(" {name}={value}"));
        }
    }
    let by: Vec<_> = q.by.iter().map(|g| g.name()).collect();
    head.push_str(&format!(" by {}", by.join(",")));
    if r.lines.is_empty() {
        return format!("{head}\nno turns");
    }
    let mut out = vec![head];
    out.extend(r.lines.iter().map(|l| line(&l.key.join(" "), l)));
    out.push(line("total", &r.total));
    out.join("\n")
}
