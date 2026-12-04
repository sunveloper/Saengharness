//! Reads the log back: records, a filter, a short render; `saengharness diag log` prints them.
//! Also the pieces of `diag job`, `diag thread` and
//! `diag feature` (docs/dev-scripts.md).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use chrono::{DateTime, Local, NaiveDateTime};
use regex::{Regex, RegexBuilder};
use rusqlite::Connection;

/// Level names in the file, least severe first; `--level` takes any of them, any case.
pub const LEVELS: [&str; 5] = ["TRACE", "DEBUG", "INFO", "WARNING", "ERROR"];
/// Lines kept below a record's head: the decisive frame and the error.
const TAIL: usize = 3;
/// Characters kept per line.
const WIDTH: usize = 300;
/// Characters kept by [`preview`].
const PREVIEW: usize = 120;
/// Session files larger than this are listed by size only.
const SMALL_FILE: u64 = 64 * 1024;

static HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}),\d+\] \[([A-Z]+)\]").expect("valid regex")
});

/// One entry: its head line, then the lines below it that have no head (a trace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// `YYYY-MM-DD HH:MM:SS`.
    pub time: String,
    pub level: String,
    pub lines: Vec<String>,
}

/// What [`select`] keeps. Default = the CLI's: WARNING and up, the last 20.
#[derive(Debug, Clone)]
pub struct Filter {
    /// Minimum level, any case; unknown = WARNING.
    pub level: String,
    /// Matched against every line of a record; build it with [`grep`].
    pub grep: Option<Regex>,
    /// `HH:MM` on the log's latest day, or `YYYY-MM-DD HH:MM`.
    pub since: Option<String>,
    /// The last `n` records; 0 = all.
    pub n: usize,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            level: "WARNING".into(),
            grep: None,
            since: None,
            n: 20,
        }
    }
}

/// The `--grep` regex: case-insensitive.
pub fn grep(pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern).case_insensitive(true).build()
}

/// Splits `text` (LF or CRLF) into records; lines above the first head are dropped.
pub fn parse(text: &str) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    for line in text.lines() {
        if let Some(head) = HEAD.captures(line) {
            records.push(Record {
                time: head[1].to_owned(),
                level: head[2].to_owned(),
                lines: vec![line.to_owned()],
            });
        } else if let Some(last) = records.last_mut() {
            last.lines.push(line.to_owned());
        }
    }
    records
}

/// The records `filter` keeps, oldest first.
pub fn select<'a>(records: &'a [Record], filter: &Filter) -> Vec<&'a Record> {
    let floor = rank(&filter.level).unwrap_or(3);
    let since = filter.since.as_deref().map(|since| match records.last() {
        Some(last) if since.len() <= 5 => format!("{} {since}", &last.time[..10]),
        _ => since.to_owned(),
    });
    let mut picked: Vec<&Record> = records
        .iter()
        .filter(|r| rank(&r.level).is_some_and(|rank| rank >= floor))
        .filter(|r| {
            since
                .as_deref()
                .is_none_or(|since| r.time.as_str() >= since)
        })
        .filter(|r| {
            let grep = filter.grep.as_ref();
            grep.is_none_or(|re| r.lines.iter().any(|line| re.is_match(line)))
        })
        .collect();
    if filter.n > 0 && picked.len() > filter.n {
        picked.drain(..picked.len() - filter.n);
    }
    picked
}

/// `label` and the head cut to 300 characters, then the last 3 lines below it, with
/// `    … N lines` for the ones cut.
pub fn render(record: &Record, label: &str) -> String {
    let Some((head, rest)) = record.lines.split_first() else {
        return String::new();
    };
    let mut out = vec![format!("{label} {}", cut(head)).trim().to_owned()];
    if rest.len() > TAIL {
        out.push(format!("    … {} lines", rest.len() - TAIL));
    }
    let tail = &rest[rest.len().saturating_sub(TAIL)..];
    out.extend(tail.iter().map(|line| format!("    {}", cut(line.trim()))));
    out.join("\n")
}

fn rank(level: &str) -> Option<usize> {
    LEVELS
        .iter()
        .position(|name| name.eq_ignore_ascii_case(level))
}

fn cut(line: &str) -> &str {
    crate::text::clip_chars(line, WIDTH)
}

/// Every archive of `base` on disk, oldest first (numbered `.3` .. `.1`, then `.<date>[.<n>]`),
/// then `base` itself (whether or not it exists).
pub fn rotated(base: &Path) -> Vec<PathBuf> {
    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default(); // silent-ok: no file name, no error: then no archive matches and only base is returned
    let dir = base.parent().unwrap_or(Path::new("."));
    let mut archives: Vec<(crate::log::Archive, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            crate::log::Archive::parse(&name, &e.file_name().to_string_lossy())
                .map(|key| (key, e.path()))
        })
        .collect();
    archives.sort();
    let mut files: Vec<PathBuf> = archives.into_iter().map(|(_, path)| path).collect();
    files.push(base.to_path_buf());
    files
}

/// `id` as a whole word: not inside a longer run of letters, digits, `_` or `-`.
pub fn id_regex(id: &str) -> Regex {
    let pattern = format!(r"(?:^|[^\w-]){}(?:$|[^\w-])", regex::escape(id));
    Regex::new(&pattern).expect("escaped id is a valid regex")
}

/// Some line of `record` (head, fields or trace) holds the [`id_regex`] match.
pub fn mentions(record: &Record, id: &Regex) -> bool {
    record.lines.iter().any(|line| id.is_match(line))
}

/// The records `keep` accepts, oldest first; the last `n`, 0 = all.
pub fn pick(records: &[Record], n: usize, keep: impl Fn(&Record) -> bool) -> Vec<&Record> {
    let mut picked: Vec<&Record> = records.iter().filter(|r| keep(r)).collect();
    if n > 0 && picked.len() > n {
        picked.drain(..picked.len() - n);
    }
    picked
}

/// The head line after `[time] [LEVEL] `: message, then fields.
pub fn message(record: &Record) -> &str {
    let head = record.lines.first().map_or("", String::as_str);
    HEAD.find(head)
        .map_or(head, |found| head[found.end()..].trim_start())
}

/// The message starts with `<prefix>: ` (the agent log convention's feature prefix).
pub fn has_feature(record: &Record, prefix: &str) -> bool {
    message(record)
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with(": "))
}

/// `first <time>, last <time>, duration <XhYmZs>` over `records` (oldest first); `None` empty.
pub fn span(records: &[&Record]) -> Option<String> {
    let (first, last) = (records.first()?, records.last()?);
    let parse = |time: &str| NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S").ok(); // silent-ok: unparsable timestamp falls back to a 0s duration, a display value
    let secs = match (parse(&first.time), parse(&last.time)) {
        (Some(a), Some(b)) => (b - a).num_seconds().max(0),
        _ => 0,
    };
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let duration = match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m{s}s"),
        _ => format!("{h}h{m}m{s}s"),
    };
    Some(format!(
        "first {}, last {}, duration {duration}",
        first.time, last.time
    ))
}

/// The first 120 chars on one line (`\r` dropped, `\n` written as `\\n`), `…` when cut.
pub fn preview(text: &str) -> String {
    crate::text::clip_with(text, PREVIEW, "…")
        .replace('\r', "")
        .replace('\n', "\\n")
}

/// `name(len=N): "preview"`; `len` in chars.
pub fn text_field(name: &str, text: &str) -> String {
    format!(
        "{name}(len={}): \"{}\"",
        text.chars().count(),
        preview(text)
    )
}

/// One line per entry of `dir`, by name: `  name  N B  mtime  "preview"`; over 64 KiB or not
/// UTF-8: size only; a subdir: `  name/  mtime`.
pub fn session_files(dir: &Path) -> io::Result<Vec<String>> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    let mut lines = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata()?;
        let mtime = mtime(meta.modified().ok());
        if meta.is_dir() {
            lines.push(format!("  {name}/  {mtime}"));
            continue;
        }
        let size = meta.len();
        let tail = if size > SMALL_FILE {
            "(over 64 KiB, not read)".to_owned()
        } else {
            match fs::read(entry.path()).map(String::from_utf8) {
                Ok(Ok(text)) => format!("\"{}\"", preview(&text)),
                Ok(Err(_)) => "(binary)".to_owned(), // silent-ok: non-UTF-8 file is shown to the reader as (binary)
                Err(err) => format!("(unreadable: {err})"),
            }
        };
        lines.push(format!("  {name}  {size} B  {mtime}  {tail}"));
    }
    Ok(lines)
}

/// The last `n` (0 = all) `transcript` rows of `channel`, oldest first:
/// `  #id time backend=b prompt(..) result(..)`.
pub fn transcript_rows(conn: &Connection, channel: i64, n: usize) -> rusqlite::Result<Vec<String>> {
    let limit = i64::try_from(n).ok().filter(|&n| n > 0).unwrap_or(-1);
    let mut stmt = conn.prepare(
        "SELECT id, backend, prompt, result, timestamp FROM (
             SELECT * FROM transcript WHERE channel_id = ?1 ORDER BY id DESC LIMIT ?2
         ) ORDER BY id",
    )?;
    let rows = stmt.query_map((channel, limit), |row| {
        let backend: Option<String> = row.get(1)?;
        Ok(format!(
            "  #{} {} backend={} {} {}",
            row.get::<_, i64>(0)?,
            unix_time(row.get(4)?),
            backend.as_deref().unwrap_or("?"),
            text_field("prompt", &row.get::<_, String>(2)?),
            text_field("result", &row.get::<_, String>(3)?),
        ))
    })?;
    rows.collect()
}

/// Every `pending_jobs` row of `channel`: `  job=id backend=b pid=p started=time prompt(..)`.
pub fn pending_rows(conn: &Connection, channel: i64) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT job_id, backend, pid, started_at, prompt FROM pending_jobs
         WHERE channel_id = ?1 ORDER BY started_at",
    )?;
    let rows = stmt.query_map([channel], |row| {
        let pid: Option<i64> = row.get(2)?;
        Ok(format!(
            "  job={} backend={} pid={} started={} {}",
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            pid.map_or_else(|| "-".to_owned(), |pid| pid.to_string()),
            unix_time(row.get(3)?),
            text_field("prompt", &row.get::<_, String>(4)?),
        ))
    })?;
    rows.collect()
}

/// Every `<home>/.claude*/projects/*<channel>*/*.jsonl`: `  path  N B  mtime`, by path. Never
/// opens a file.
pub fn claude_transcripts(home: &Path, channel: &str) -> Vec<String> {
    let mut found: Vec<(PathBuf, fs::Metadata)> = Vec::new();
    for config in subdirs(home).filter(|path| name_of(path).starts_with(".claude")) {
        let projects =
            subdirs(&config.join("projects")).filter(|path| name_of(path).contains(channel));
        for project in projects {
            let Ok(entries) = fs::read_dir(&project) else {
                continue;
            };
            for path in entries.flatten().map(|entry| entry.path()) {
                if path.extension().is_some_and(|ext| ext == "jsonl")
                    && let Ok(meta) = fs::metadata(&path)
                    && meta.is_file()
                {
                    found.push((path, meta));
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .into_iter()
        .map(|(path, meta)| {
            format!(
                "  {}  {} B  {}",
                path.display(),
                meta.len(),
                mtime(meta.modified().ok())
            )
        })
        .collect()
}

/// Subdirs of `dir`; none when it cannot be read.
fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Local `YYYY-MM-DD HH:MM:SS`, `-` when unknown.
fn mtime(time: Option<SystemTime>) -> String {
    time.map_or_else(
        || "-".to_owned(),
        |time| {
            DateTime::<Local>::from(time)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        },
    )
}

/// Unix seconds as local `YYYY-MM-DD HH:MM:SS`; `-` when NULL.
fn unix_time(secs: Option<f64>) -> String {
    secs.and_then(|secs| DateTime::from_timestamp_millis((secs * 1000.0) as i64))
        .map_or_else(
            || "-".to_owned(),
            |time| {
                time.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        )
}
