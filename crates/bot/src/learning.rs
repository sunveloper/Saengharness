//! Learning: repeated failures and repeated wins in the
//! experience store become skill drafts at `<data>/skills/<name>/SKILL.md` (`status: draft`),
//! a struggling active skill gets a `-v{n+1}` draft, `!learn <topic>` drafts one on demand, and
//! `!skill judge|approve|reject` review, promote or drop drafts. Learned clusters live in the
//! `learned_clusters` table of bot.db. Doc: `docs/learning.md`.

use common::store::Db;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use common::clock::secs_f64 as now;

use memory::experience::{Record, load_experience};
use regex::Regex;
use rusqlite::{Connection, params};
use twilight_model::id::Id;

use crate::backends::ANVIL;
use crate::jobs::RunBackend;
use crate::kill_job::is_error_result;
use crate::out::{DISCORD_CHUNK_SIZE, Message, Out, chunk_text};
use crate::session::SessionStore;
use crate::skills::{EMBEDDED, Host, Library, Skills, valid_name};
use crate::t;

pub const SCHEMA: &str = "CREATE TABLE learned_clusters (
    signature TEXT PRIMARY KEY,
    skill TEXT NOT NULL,
    ts REAL NOT NULL,
    tokens TEXT
);";

/// The channel id teacher and judge runs use (their own backend session, never a thread's).
pub const LEARNING_CHANNEL: u64 = 999;

pub const LEARN_MIN_FAILURES: usize = 3;
pub const LEARN_WINDOW_DAYS: u64 = 7;
pub const SUCCESS_MIN_TURNS: usize = 3;
pub const SUCCESS_WINDOW_DAYS: u64 = 7;
pub const SUCCESS_SIMILARITY: f64 = 0.5;
const SUCCESS_MAX_SCAN: usize = 400;
pub const IMPROVE_MIN_TURNS: usize = 10;
pub const IMPROVE_ERROR_RATE: f64 = 0.4;
pub const IMPROVE_WINDOW_DAYS: u64 = 30;
const LEARN_RATE_LIMIT: Duration = Duration::from_secs(600);
const AUTO_RATE_LIMIT: Duration = Duration::from_secs(3600);
const SUCCESS_RATE_LIMIT: Duration = Duration::from_secs(7200);
const JUDGE_RATE_LIMIT: Duration = Duration::from_secs(600);
const MAX_TEACHERS_PER_TRIGGER: usize = 2;
const TEACHER_SAMPLE_TURNS: usize = 5;
const LEARN_TOPIC_TURNS: usize = 8;
pub const JUDGE_MAX_CASES: usize = 5;
const JUDGE_CASE_CHARS: usize = 200;
const DAY: f64 = 86_400.0;

const STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "to", "of", "in", "on", "for", "with", "is", "are", "was",
    "were", "be", "please", "help", "me", "my", "it", "this", "that", "you", "can", "could",
    "would", "do", "does", "make",
];
/// Thai stopwords of the task tokenizer, space-separated.
// lang-ok: tokenizer data matched against owner prompts, never posted
const STOPWORDS_TH: &str = "ช่วย หน่อย ที ให้ ได้ ไหม มั้ย ครับ คะ ค่ะ แล้ว ด้วย อยาก ขอ ที่ และ หรือ เป็น คือ จะ";

// Teacher prompts are English only: prompts to a backend (docs/i18n.md#prompts-to-backends).
const RULE_FRONTMATTER: &str = "- Frontmatter is required: `name: <name>`, `description: <under 60 characters>`; never write `status:` yourself\n";
const RULE_TAIL: &str = "- Write the skill in the language the user used (the samples above)\n- Reply with the SKILL.md content only (frontmatter + body), no other explanation\n- The skill name is lowercase a-z0-9 joined by `-` or `_`, at most 64 characters\n";

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(text: &str, max: usize) -> String {
    common::text::clip_chars(text, max).to_owned()
}

// ── classification ──────────────────────────────────────────────────

/// `_cluster_key`: lowercase, digit runs -> `#`, whitespace collapsed, first 140 chars.
pub fn cluster_key(result: &str) -> String {
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    let digits = DIGITS.get_or_init(|| Regex::new(r"\d+").expect("static regex"));
    cut(
        &squash(&digits.replace_all(&result.to_lowercase(), "#")),
        140,
    )
}

fn flagged_error(entry: &Record) -> bool {
    entry.status == "error" || entry.error_flags.is_error
}

/// The row's verdict decides (ROADMAP §5.4: `experience.verified` is the one source; the owner's
/// 👍/👎 writes it through `feedback::set_feedback`, the verify gate before it): `false` =
/// failure, `true` = not; unverified = status `error` or `is_error`.
pub fn is_failure(entry: &Record) -> bool {
    entry.verified.map_or_else(|| flagged_error(entry), |v| !v)
}

/// `true` = success, `false` = not; unverified = status `done` and not `is_error`.
pub fn is_success(entry: &Record) -> bool {
    entry
        .verified
        .unwrap_or_else(|| entry.status == "done" && !entry.error_flags.is_error)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Failure,
    Success,
}

/// Turns of one kind that repeat: same error key (failure) or similar task tokens (success).
#[derive(Debug, Clone)]
pub struct Cluster {
    pub kind: Kind,
    pub backend: String,
    pub key: String,
    pub tokens: BTreeSet<String>,
    pub count: usize,
    pub turns: Vec<Record>,
    pub channel: i64,
}

impl Cluster {
    /// The `learned_clusters` key: `{backend}|{key}`, `success|{backend}|{key}` for wins.
    pub fn signature(&self) -> String {
        match self.kind {
            Kind::Failure => format!("{}|{}", self.backend, self.key),
            Kind::Success => format!("success|{}|{}", self.backend, self.key),
        }
    }
}

fn in_window(entry: &Record, now: f64, days: u64) -> bool {
    now - entry.ts <= days as f64 * DAY
}

/// `_failure_clusters`: failures in the window grouped by (backend, key), `>= min_count`,
/// biggest first.
pub fn failure_clusters(
    records: &[Record],
    now: f64,
    min_count: usize,
    window_days: u64,
) -> Vec<Cluster> {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut groups: HashMap<(String, String), Vec<Record>> = HashMap::new();
    for entry in records {
        if !in_window(entry, now, window_days) || !is_failure(entry) {
            continue;
        }
        let key = cluster_key(&entry.result);
        if key.is_empty() {
            continue;
        }
        let id = (entry.backend.clone(), key);
        let group = groups.entry(id.clone()).or_default();
        if group.is_empty() {
            order.push(id);
        }
        group.push(entry.clone());
    }
    let mut clusters: Vec<Cluster> = order
        .into_iter()
        .filter_map(|id| {
            let turns = groups.remove(&id)?;
            (turns.len() >= min_count).then(|| Cluster {
                kind: Kind::Failure,
                channel: turns.last().map_or(0, |t| t.channel),
                count: turns.len(),
                backend: id.0,
                key: id.1,
                tokens: BTreeSet::new(),
                turns,
            })
        })
        .collect();
    clusters.sort_by_key(|c| std::cmp::Reverse(c.count));
    clusters
}

/// `_task_tokens`: lowercase words (digits -> `#`) of 2+ chars, Thai runs too, no stopwords.
pub fn task_tokens(prompt: &str) -> BTreeSet<String> {
    static WORDS: OnceLock<Regex> = OnceLock::new();
    let words = WORDS.get_or_init(|| {
        // lang-ok: regex matching Thai words in owner prompts, never posted
        Regex::new(r"[a-z0-9_.]{2,}|[฀-๿]{2,}").expect("static regex")
    });
    let digits = Regex::new(r"\d+").expect("static regex");
    let text = digits.replace_all(&prompt.to_lowercase(), "#").into_owned();
    words
        .find_iter(&text)
        .map(|m| m.as_str().to_owned())
        .filter(|w| {
            !STOPWORDS.contains(&w.as_str()) && !STOPWORDS_TH.split(' ').any(|s| s == w.as_str())
        })
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f64 / union as f64
}

/// `_success_clusters`: wins in the window (last 400), each joining the first seed whose
/// tokens overlap `>= similarity`; `>= min_count`, biggest first.
pub fn success_clusters(
    records: &[Record],
    now: f64,
    min_count: usize,
    window_days: u64,
    similarity: f64,
) -> Vec<Cluster> {
    let wins: Vec<&Record> = records
        .iter()
        .filter(|e| in_window(e, now, window_days) && is_success(e) && !e.prompt.trim().is_empty())
        .collect();
    let wins = &wins[wins.len().saturating_sub(SUCCESS_MAX_SCAN)..];
    let mut groups: Vec<(BTreeSet<String>, Vec<Record>)> = Vec::new();
    for entry in wins {
        let tokens = task_tokens(&entry.prompt);
        if tokens.len() < 2 {
            continue;
        }
        match groups
            .iter_mut()
            .find(|(seed, _)| jaccard(seed, &tokens) >= similarity)
        {
            Some((_, turns)) => turns.push((*entry).clone()),
            None => groups.push((tokens, vec![(*entry).clone()])),
        }
    }
    let mut clusters: Vec<Cluster> = groups
        .into_iter()
        .filter(|(_, turns)| turns.len() >= min_count)
        .map(|(seed, turns)| {
            let (backend, channel) = turns
                .last()
                .map_or((String::new(), 0), |t| (t.backend.clone(), t.channel));
            Cluster {
                kind: Kind::Success,
                backend,
                key: cut(&seed.iter().cloned().collect::<Vec<_>>().join(" "), 140),
                tokens: seed,
                count: turns.len(),
                channel,
                turns,
            }
        })
        .collect();
    clusters.sort_by_key(|c| std::cmp::Reverse(c.count));
    clusters
}

/// `_skill_fail_stats`: `(turns, errors)` in the last 30 days with `skill` active.
pub fn skill_fail_stats(records: &[Record], skill: &str, now: f64) -> (usize, usize) {
    let used: Vec<&Record> = records
        .iter()
        .filter(|e| in_window(e, now, IMPROVE_WINDOW_DAYS) && uses(e, skill))
        .collect();
    (used.len(), used.iter().filter(|e| flagged_error(e)).count())
}

fn uses(entry: &Record, skill: &str) -> bool {
    entry
        .active_skills
        .as_ref()
        .is_some_and(|s| s.iter().any(|n| n == skill))
}

// ── rate limit ──────────────────────────────────────────────────────

/// One timestamp per channel shared by every teacher kind; a blocked call keeps the old stamp.
#[derive(Default)]
pub struct Limiter(Mutex<HashMap<u64, Instant>>);

impl Limiter {
    /// `true` = a teacher ran on `channel` less than `window` ago; otherwise stamps now.
    pub fn limited(&self, channel: u64, window: Duration) -> bool {
        let mut stamps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if stamps
            .get(&channel)
            .is_some_and(|t| now.duration_since(*t) < window)
        {
            return true;
        }
        stamps.insert(channel, now);
        false
    }
}

// ── drafts ──────────────────────────────────────────────────────────

/// `_test_cases_from_cluster`: the last 10 prompts, whitespace-squashed, 200 chars, deduped
/// case-insensitively, at most 5.
pub fn test_cases_from(turns: &[Record]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut cases = Vec::new();
    for turn in &turns[turns.len().saturating_sub(10)..] {
        let case = cut(&squash(&turn.prompt), JUDGE_CASE_CHARS);
        if case.is_empty() || !seen.insert(case.to_lowercase()) {
            continue;
        }
        cases.push(case);
        if cases.len() == JUDGE_MAX_CASES {
            break;
        }
    }
    cases
}

/// `test_cases:` of a skill: a JSON list, else `|`-separated; blanks dropped.
pub fn skill_test_cases(meta: &BTreeMap<String, String>) -> Vec<String> {
    let Some(raw) = meta.get("test_cases").map(|s| s.trim()) else {
        return Vec::new();
    };
    let items: Vec<String> = match serde_json::from_str::<Vec<serde_json::Value>>(raw) {
        Ok(list) => list
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        // silent-ok: non-JSON input is the normal case; falls back to a '|' split
        Err(_) => raw.split('|').map(str::to_owned).collect(),
    };
    items
        .iter()
        .map(|s| squash(s))
        .filter(|s| !s.is_empty())
        .collect()
}

/// `_ensure_frontmatter_field`: sets `key: value` in the front matter (replacing a `key:`
/// line, else adding it before the closing fence); no front matter = a new one.
pub fn set_field(text: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let field = format!("{key}: {value}");
    if lines.first().is_some_and(|l| l.trim() == "---") {
        match (1..lines.len()).find(|&i| lines[i].trim() == "---") {
            None => lines.insert(1, field),
            Some(close) => {
                let prefix = format!("{}:", key.to_lowercase());
                match (1..close).find(|&i| lines[i].trim().to_lowercase().starts_with(&prefix)) {
                    Some(i) => lines[i] = field,
                    None => lines.insert(close, field),
                }
            }
        }
    } else {
        lines.splice(0..0, ["---".to_owned(), field, "---".to_owned()]);
    }
    lines.join("\n")
}

/// Writes `text` next to `path` then renames it over `path`: no half-written SKILL.md.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        // silent-ok: best-effort cleanup of the tmp file; the write error is returned to the caller
        let _ = std::fs::remove_file(&tmp);
    })
}

/// `_write_draft`: `<dir>/<name>/SKILL.md` with `status: draft`, `source`, `cluster` and
/// `test_cases` set; `false` = invalid name or the write failed.
pub fn write_draft(
    dir: &Path,
    name: &str,
    text: &str,
    source: &str,
    cluster: Option<&str>,
    cases: &[String],
) -> bool {
    if !valid_name(name) {
        tracing::warn!(name, "learning: draft refused, invalid name");
        return false;
    }
    let mut text = set_field(text.trim(), "status", "draft");
    text = set_field(&text, "source", source);
    if let Some(cluster) = cluster {
        text = set_field(&text, "cluster", cluster);
    }
    if !cases.is_empty() {
        let json = serde_json::to_string(cases)
            .inspect_err(|error| tracing::warn!(name, %error, reason = "test cases dropped from the draft", "learning: test cases not serialised"))
            .unwrap_or_default();
        text = set_field(&text, "test_cases", &json);
    }
    let target = dir.join(name);
    let written = std::fs::create_dir_all(&target)
        .and_then(|()| write_atomic(&target.join("SKILL.md"), &format!("{text}\n")));
    match written {
        Ok(()) => {
            tracing::info!(name, source, cases = cases.len(), "learning: draft written");
            true
        }
        Err(error) => {
            tracing::error!(name, %error, "learning: draft not written");
            false
        }
    }
}

/// `_parse_draft_name`: the front matter's `name:` when valid, else `fallback`.
pub fn parse_draft_name(text: &str, fallback: &str) -> String {
    static FRONT: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (front, name) = FRONT.get_or_init(|| {
        (
            Regex::new(r"(?m)^---\s*\n([\s\S]*?)^---").expect("static regex"),
            Regex::new(r"(?m)^name:\s*(.+)$").expect("static regex"),
        )
    });
    front
        .captures(text)
        .and_then(|c| name.captures(c.get(1)?.as_str()))
        .map(|c| c[1].trim().trim_matches(['"', '\'']).to_lowercase())
        .filter(|n| valid_name(n))
        .unwrap_or_else(|| fallback.to_owned())
}

/// `_slug`: the first 4 `[a-z0-9]+` words joined by `-`, else `learned`.
pub fn slug(text: &str) -> String {
    static WORD: OnceLock<Regex> = OnceLock::new();
    let word = WORD.get_or_init(|| Regex::new(r"[a-z0-9]+").expect("static regex"));
    let lower = text.to_lowercase();
    let words: Vec<&str> = word.find_iter(&lower).take(4).map(|m| m.as_str()).collect();
    if words.is_empty() {
        return "learned".to_owned();
    }
    cut(&words.join("-"), 64)
}

/// `_unique_name`: `base`, `base-2`, `base-3`, ... the first one with no dir yet.
pub fn unique_name(dir: &Path, base: &str) -> String {
    let taken = |n: &str| dir.join(n).exists() || EMBEDDED.iter().any(|(e, _)| *e == n);
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|i| format!("{base}-{i}"))
        .find(|n| !taken(n))
        // silent-ok: the infinite range always finds a free name; never None
        .unwrap_or_default()
}

// ── judge ───────────────────────────────────────────────────────────

/// `_judge_prompt`: the draft, its cases and the one-line VERDICT contract.
pub fn judge_prompt(name: &str, body: &str, cases: &[String]) -> String {
    let listed = if cases.is_empty() {
        "(none)".to_owned()
    } else {
        cases
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{}. {c}", i + 1))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "You are reviewing a draft SKILL.md written by another agent from past conversations. \
Judge ONLY whether the draft would actually help on the test cases below. Be strict: a vague \
draft that restates the task is a `revise`, and a draft that contradicts the cases is a \
`reject`.\n\nSkill name: {name}\n\n--- DRAFT ---\n{body}\n--- END DRAFT ---\n\nTest cases \
(real prompts this skill is meant to cover):\n{listed}\n\nAnswer with EXACTLY one line, nothing \
else:\nVERDICT: <pass|revise|reject> - <one short sentence of reasoning>"
    )
}

/// `_parse_verdict`: the first `VERDICT:` line; anything unparseable is `revise`, never `pass`.
pub fn parse_verdict(text: &str) -> (String, String) {
    const SEP: &[char] = &[' ', '-', '–', '—', '.'];
    for line in text.lines().map(str::trim) {
        if !line.to_uppercase().starts_with("VERDICT:") {
            continue;
        }
        let rest = line.split_once(':').map_or("", |(_, r)| r).trim();
        let token = rest.split_whitespace().next().unwrap_or("");
        let word = token.trim_matches(SEP).to_lowercase();
        if matches!(word.as_str(), "pass" | "revise" | "reject") {
            let after: String = rest.chars().skip(word.chars().count()).collect();
            let reason = cut(&squash(after.trim_matches(SEP)), 200);
            return (word, reason);
        }
    }
    (
        "revise".to_owned(),
        "judge did not answer in the required format".to_owned(),
    )
}

/// `_run_judge`: a fresh harness session reviews the draft; the verdict is written to its
/// `judge:` / `judged_at:` fields and never changes `status:`. `None` = no skill or no answer.
pub fn run_judge(dir: &Path, name: &str, teacher: &dyn Teacher) -> Option<(String, String)> {
    let skill = Library::new(Some(dir.to_path_buf())).load(name)?;
    let cases: Vec<String> = skill_test_cases(&skill.meta)
        .into_iter()
        .take(JUDGE_MAX_CASES)
        .collect();
    tracing::info!(name, cases = cases.len(), "learning: judge run");
    let answer = teacher.teach(ANVIL, &judge_prompt(name, &skill.body, &cases), true);
    if answer.trim().is_empty() || is_error_result(&answer) {
        tracing::warn!(name, answer = %cut(&answer, 120), "learning: judge got no answer");
        return None;
    }
    let (verdict, reason) = parse_verdict(&answer);
    let path = dir.join(name).join("SKILL.md");
    let stamped = std::fs::read_to_string(&path).and_then(|text| {
        let field = if reason.is_empty() {
            verdict.clone()
        } else {
            format!("{verdict} - {reason}")
        };
        let text = set_field(&text, "judge", &field);
        let at = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        write_atomic(&path, &set_field(&text, "judged_at", &at))
    });
    match stamped {
        Ok(()) => tracing::info!(name, verdict, "learning: judge verdict"),
        Err(error) => tracing::warn!(name, %error, "learning: judge verdict not saved"),
    }
    Some((verdict, reason))
}

// ── teacher ─────────────────────────────────────────────────────────

/// Runs one prompt on a backend and returns its reply text (`❌...` / empty = failed).
pub trait Teacher: Send + Sync {
    fn teach(&self, backend: &str, prompt: &str, fresh: bool) -> String;
}

/// The real teacher: the job consumer's backend runner on [`LEARNING_CHANNEL`]; `fresh` arms a
/// new session first.
pub struct BackendTeacher {
    backend: OnceLock<Weak<dyn RunBackend>>,
    sessions: Arc<SessionStore>,
}

impl BackendTeacher {
    pub fn new(sessions: Arc<SessionStore>) -> Self {
        Self {
            backend: OnceLock::new(),
            sessions,
        }
    }

    /// The runner is built after the teacher (it holds the learning), so it is attached late.
    pub fn attach(&self, backend: Weak<dyn RunBackend>) {
        // silent-ok: OnceLock already set means attached once before; the first runner stays
        let _ = self.backend.set(backend);
    }
}

impl Teacher for BackendTeacher {
    fn teach(&self, backend: &str, prompt: &str, fresh: bool) -> String {
        let Some(run) = self.backend.get().and_then(Weak::upgrade) else {
            tracing::warn!(backend, "learning: teacher skipped, no backend runner");
            return "❌ no backend runner".to_owned();
        };
        if fresh {
            self.sessions.arm_force_new(LEARNING_CHANNEL);
        }
        tracing::info!(backend, fresh, len = prompt.len(), "learning: teacher run");
        run.run(backend, prompt, LEARNING_CHANNEL, "learning")
    }
}

// ── prompts ─────────────────────────────────────────────────────────

fn samples(turns: &[Record], label: impl Fn(&Record) -> &'static str) -> String {
    turns
        .iter()
        .map(|t| {
            format!(
                "\n--- user asked ---\n{}\n--- backend answered ({}) ---\n{}\n",
                t.prompt,
                label(t),
                t.result
            )
        })
        .collect()
}

fn last<T>(items: &[T], n: usize) -> &[T] {
    &items[items.len().saturating_sub(n)..]
}

fn failure_prompt(c: &Cluster) -> String {
    format!(
        "You write skills for a Discord bot (Saengharness). The user hit the same failure {} times on backend `{}`.\n\
Write a SKILL.md that, once enabled, keeps this failure from happening again.\n\n\
Failed turns:{}\n\n\
Writing rules:\n{RULE_FRONTMATTER}\
- The body has 3 parts: (1) when to use it (2) the steps to take (3) what never to do; specific to this case, not general advice\n{RULE_TAIL}",
        c.count,
        c.backend,
        samples(last(&c.turns, TEACHER_SAMPLE_TURNS), |_| { "failed" }),
    )
}

fn success_prompt(c: &Cluster) -> String {
    format!(
        "You write skills for a Discord bot (Saengharness). The user asked for this kind of task {} times and the bot succeeded every time on backend `{}`.\n\
Write a SKILL.md that turns how this task is done into a reusable playbook, so the next run is faster and the result stays consistent.\n\n\
Successful turns:{}\n\n\
Writing rules:\n{RULE_FRONTMATTER}\
- The body has 3 parts: (1) when to use it (2) the steps that worked, in the real order from the samples (3) what never to do\n\
- Summarize *what was actually done* in the samples; invent no step that does not appear and write no general advice\n{RULE_TAIL}",
        c.count,
        c.backend,
        samples(last(&c.turns, TEACHER_SAMPLE_TURNS), |_| { "succeeded" }),
    )
}

/// `!learn <topic>`: the matching turns, each labelled by outcome (the row's `verified` decides).
fn topic_prompt(topic: &str, turns: &[Record]) -> String {
    format!(
        "You write skills for a Discord bot (Saengharness). The user asked to sum up the experience on the topic `{topic}` as a skill.\n\
Write a SKILL.md that makes the next task on this topic go better: repeat what succeeded and avoid what failed.\n\n\
Related turns ({} turns):{}\n\n\
Writing rules:\n{RULE_FRONTMATTER}\
- The body has 3 parts: (1) when to use it (2) the steps that worked in the successful turns (3) what never to do, from the failed turns\n\
- Summarize *what was actually done* in the samples; invent no step that does not appear and write no general advice\n{RULE_TAIL}",
        turns.len(),
        samples(turns, |t| if is_failure(t) {
            "failed"
        } else {
            "succeeded"
        }),
    )
}

fn improve_prompt(
    name: &str,
    turns: usize,
    errors: usize,
    body: &str,
    failed: &[Record],
) -> String {
    format!(
        "You write skills for a Discord bot (Saengharness). Skill `{name}` is enabled and failed {errors}/{turns} of the turns that used it.\n\
Write a new SKILL.md version that fixes the weak points of the current one.\n\n\
--- current skill ---\n{body}\n\n\
--- turns that failed while using this skill ---{}\n\n\
Writing rules:\n\
- Frontmatter is required: `name: <new name>` (e.g. <name>-v2), `description: <under 60 characters>`, `version: 2`; never write `status:` yourself\n\
- The body has 3 parts: (1) when to use it (2) the steps to take (3) what never to do; specific, fixing what failed, not general advice\n\
- Reply with the SKILL.md content only (frontmatter + body), no other explanation\n",
        samples(failed, |_| { "failed" }),
    )
}

// ── the learner ─────────────────────────────────────────────────────

/// What a scan reads: experience rows (their `verified` holds the owner's 👍/👎) and the
/// learned rows.
struct Snapshot {
    records: Vec<Record>,
    learned: Vec<(String, Option<String>)>,
}

/// The learner: drafts dir, bot.db (experience + `learned_clusters`), the teacher, the limiter.
pub struct Learning {
    dir: PathBuf,
    db: Db,
    teacher: Arc<dyn Teacher>,
    limiter: Limiter,
    /// One auto pass at a time, so two finished turns never learn the same cluster twice.
    running: tokio::sync::Mutex<()>,
}

impl Learning {
    /// `dir`: `<data>/skills`; `conn`: bot.db with the memory and bot migrations.
    pub fn new(dir: PathBuf, conn: Connection, teacher: Arc<dyn Teacher>) -> Self {
        Self {
            dir,
            db: Db::new(conn),
            teacher,
            limiter: Limiter::default(),
            running: tokio::sync::Mutex::new(()),
        }
    }

    fn snapshot(&self) -> Snapshot {
        let conn = self.db.conn();
        let records = load_experience(&conn).unwrap_or_else(|error| {
            tracing::warn!(%error, "learning: experience not loaded");
            Vec::new()
        });
        let learned = conn
            .prepare("SELECT signature, tokens FROM learned_clusters")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "learning: learned_clusters not read");
                Vec::new()
            });
        Snapshot { records, learned }
    }

    async fn load(self: &Arc<Self>) -> Snapshot {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.snapshot())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "learning: scan failed");
                Snapshot {
                    records: Vec::new(),
                    learned: Vec::new(),
                }
            })
    }

    fn mark_learned(&self, signature: &str, skill: &str, tokens: Option<String>) {
        let conn = self.db.conn();
        let written = conn.execute(
            "INSERT OR REPLACE INTO learned_clusters (signature, skill, ts, tokens) VALUES (?1, ?2, ?3, ?4)",
            params![signature, skill, now(), tokens],
        );
        match written {
            Ok(_) => tracing::info!(signature, skill, "learning: cluster marked learned"),
            Err(error) => tracing::error!(signature, %error, "learning: cluster not marked"),
        }
    }

    /// The teacher's answer off the async runtime; `None` = error or empty (WARN).
    async fn teach(&self, backend: &str, prompt: String, fresh: bool) -> Option<String> {
        let teacher = self.teacher.clone();
        let who = backend.to_owned();
        let answer = tokio::task::spawn_blocking(move || teacher.teach(&who, &prompt, fresh))
            .await
            .unwrap_or_default();
        if answer.trim().is_empty() || is_error_result(&answer) {
            tracing::warn!(backend, answer = %cut(&answer, 120), "learning: teacher failed");
            return None;
        }
        Some(answer)
    }

    /// `_handle_learn_command`: `!learn <topic>` drafts a skill from the turns that mention it.
    pub async fn learn_command<H: Host>(self: &Arc<Self>, host: &H, channel: u64, content: &str) {
        let topic = content
            .trim()
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest.trim());
        tracing::info!(channel, topic, "learning: !learn");
        if topic.is_empty() {
            host.say(t!(
                th: "ใช้: `!learn <หัวข้อ>` — ให้ backend สร้าง skill draft จากประสบการณ์ที่ผ่านมาเกี่ยวกับหัวข้อนั้น (แล้ว `!skill approve <ชื่อ>`)",
                en: "Usage: `!learn <topic>` — have the backend draft a skill from past experience on that topic (then `!skill approve <name>`)"
            ))
            .await;
            return;
        }
        let snap = self.load().await;
        let needle = topic.to_lowercase();
        let matching: Vec<Record> = snap
            .records
            .into_iter()
            .filter(|e| {
                format!("{} {}", e.prompt, e.result)
                    .to_lowercase()
                    .contains(&needle)
            })
            .collect();
        let turns = last(&matching, LEARN_TOPIC_TURNS);
        if turns.is_empty() {
            tracing::info!(channel, topic, "learning: !learn found no experience");
            host.say(t!(
                th: "ยังไม่มีประสบการณ์เกี่ยวกับหัวข้อนี้ใน experience store — ลองรอให้บอททำงานสัก 2-3 เทิร์นก่อน หรือใช้หัวข้ออื่น",
                en: "No experience on this topic in the experience store yet — wait for the bot to work a few more turns, or try another topic"
            ))
            .await;
            return;
        }
        if self.limiter.limited(channel, LEARN_RATE_LIMIT) {
            tracing::info!(channel, "learning: !learn rate-limited");
            host.say(t!(
                th: "⏳ ยังอยู่ในช่วงจำกัดการสร้าง skill draft ของเธรดนี้ (รอ 10 นาที ระหว่างครั้ง) — กันการเรียก backend ที่เสียเงินซ้ำ ๆ",
                en: "⏳ Skill draft creation is rate-limited for this thread (wait 10 minutes between drafts) — this avoids repeated paid backend calls"
            ))
            .await;
            return;
        }
        host.say(&t!(
            th: format!("⏳ กำลังให้ backend สอนเขียน skill เกี่ยวกับ `{topic}`..."),
            en: format!("⏳ Asking the backend to write a skill about `{topic}`...")
        ))
        .await;
        let prompt = topic_prompt(topic, turns);
        let Some(answer) = self.teach(&host.backend(), prompt, false).await else {
            host.say(t!(
                th: "❌ backend สอนเขียน skill ไม่สำเร็จ — ลองใหม่หรือเปลี่ยน backend",
                en: "❌ The backend could not write the skill — try again or switch backend"
            ))
            .await;
            return;
        };
        let name = self.draft_name(&answer, &slug(topic));
        if !write_draft(
            &self.dir,
            &name,
            &answer,
            "experience",
            None,
            &test_cases_from(turns),
        ) {
            host.say(&t!(
                th: format!("❌ เขียน draft skill `{name}` ไม่สำเร็จ"),
                en: format!("❌ Could not write the skill draft `{name}`")
            ))
            .await;
            return;
        }
        host.say(&t!(
            th: format!(
                "📝 สร้าง skill draft `{name}` เกี่ยวกับ `{topic}` แล้ว — ตรวจแล้ว approve ด้วย `!skill approve {name}`"
            ),
            en: format!(
                "📝 Created skill draft `{name}` about `{topic}` — review it, then approve with `!skill approve {name}`"
            )
        ))
        .await;
    }

    fn draft_name(&self, answer: &str, base: &str) -> String {
        let fallback = unique_name(&self.dir, base);
        let name = parse_draft_name(answer, &fallback);
        if name == fallback {
            name
        } else {
            unique_name(&self.dir, &name)
        }
    }

    /// `_maybe_auto_learn`: after an error turn the failure pass plus the v2 pass, after a done
    /// turn the success pass. Returns the notices to post in the turn's channel.
    pub async fn auto(self: &Arc<Self>, error: bool) -> Vec<String> {
        let _one = self.running.lock().await;
        let snap = self.load().await;
        let now = now();
        let mut notices = Vec::new();
        let fresh: Vec<(Cluster, Duration)> = if error {
            failure_clusters(&snap.records, now, LEARN_MIN_FAILURES, LEARN_WINDOW_DAYS)
                .into_iter()
                .filter(|c| !snap.learned.iter().any(|(s, _)| *s == c.signature()))
                .map(|c| (c, AUTO_RATE_LIMIT))
                .collect()
        } else {
            success_clusters(
                &snap.records,
                now,
                SUCCESS_MIN_TURNS,
                SUCCESS_WINDOW_DAYS,
                SUCCESS_SIMILARITY,
            )
            .into_iter()
            .filter(|c| !success_already_learned(c, &snap.learned))
            .map(|c| (c, SUCCESS_RATE_LIMIT))
            .collect()
        };
        tracing::info!(error, fresh = fresh.len(), "learning: auto scan");
        for (cluster, window) in fresh.into_iter().take(MAX_TEACHERS_PER_TRIGGER) {
            if self.limiter.limited(cluster.channel as u64, window) {
                tracing::warn!(signature = %cluster.signature(), "learning: auto skipped, rate-limited");
                continue;
            }
            notices.extend(self.learn_cluster(cluster).await);
        }
        if error {
            for (name, turns, errors) in self.to_improve(&snap.records, now) {
                notices.extend(
                    self.improve(&name, turns, errors, &snap.records, &snap.learned)
                        .await,
                );
            }
        }
        notices
    }

    /// `_learn_cluster`: teacher run on the cluster's backend, draft, `learned_clusters` row.
    async fn learn_cluster(&self, cluster: Cluster) -> Option<String> {
        let signature = cluster.signature();
        tracing::info!(
            signature,
            count = cluster.count,
            "learning: teaching a cluster"
        );
        let prompt = match cluster.kind {
            Kind::Failure => failure_prompt(&cluster),
            Kind::Success => success_prompt(&cluster),
        };
        let answer = self.teach(&cluster.backend, prompt, false).await?;
        let name = self.draft_name(&answer, &slug(&cluster.key));
        let (source, tokens) = match cluster.kind {
            Kind::Failure => ("experience", None),
            Kind::Success => (
                "experience-success",
                Some(cluster.tokens.iter().cloned().collect::<Vec<_>>().join(" ")),
            ),
        };
        let cases = test_cases_from(&cluster.turns);
        if !write_draft(&self.dir, &name, &answer, source, Some(&signature), &cases) {
            return None;
        }
        self.mark_learned(&signature, &name, tokens);
        let label = crate::thread_naming::label(&cluster.backend);
        Some(match cluster.kind {
            Kind::Success => t!(
                th: format!(
                    "📗 งานแบบนี้ทำสำเร็จซ้ำ {} ครั้ง บน `{label}` — สรุปเป็น skill draft `{name}` ให้แล้ว ตรวจแล้ว approve ด้วย `!skill approve {name}` (หรือ `!skill reject` ถ้าไม่เอา)",
                    cluster.count
                ),
                en: format!(
                    "📗 This kind of task succeeded {} times in a row on `{label}` — summarized into skill draft `{name}`; review it, then approve with `!skill approve {name}` (or `!skill reject` to drop it)",
                    cluster.count
                )
            ),
            Kind::Failure => t!(
                th: format!(
                    "📝 เจอ error แบบเดิมซ้ำ ({} ครั้ง บน `{label}`) — สร้าง skill draft `{name}` ให้แล้ว ตรวจแล้ว approve ด้วย `!skill approve {name}` (หรือ `!skill reject` ถ้าไม่เอา)",
                    cluster.count
                ),
                en: format!(
                    "📝 The same error repeated ({} times on `{label}`) — created skill draft `{name}`; review it, then approve with `!skill approve {name}` (or `!skill reject` to drop it)",
                    cluster.count
                )
            ),
        })
    }

    /// `_skills_to_improve`: data-dir, non-draft skills failing `>= 40%` of `>= 10` turns.
    fn to_improve(&self, records: &[Record], now: f64) -> Vec<(String, usize, usize)> {
        let library = Library::new(Some(self.dir.clone()));
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| valid_name(n) && !EMBEDDED.iter().any(|(e, _)| e == n))
            .collect();
        names.sort();
        names
            .into_iter()
            .filter(|n| library.load(n).is_some_and(|s| !s.is_draft()))
            .filter_map(|n| {
                let (turns, errors) = skill_fail_stats(records, &n, now);
                (turns >= IMPROVE_MIN_TURNS && errors as f64 / turns as f64 >= IMPROVE_ERROR_RATE)
                    .then_some((n, turns, errors))
            })
            .take(MAX_TEACHERS_PER_TRIGGER)
            .collect()
    }

    /// `_improve_skill`: a `-v{n+1}` draft that `!skill approve` swaps in for the original;
    /// once per original version (`improve|{name}|v{n}` in `learned_clusters`).
    async fn improve(
        &self,
        orig: &str,
        turns: usize,
        errors: usize,
        records: &[Record],
        learned: &[(String, Option<String>)],
    ) -> Option<String> {
        let skill = Library::new(Some(self.dir.clone())).load(orig)?;
        let version: u32 = skill
            .meta
            .get("version")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1);
        let signature = format!("improve|{orig}|v{version}");
        if learned.iter().any(|(s, _)| *s == signature) {
            tracing::info!(signature, "learning: v2 already drafted");
            return None;
        }
        tracing::info!(orig, turns, errors, "learning: drafting an improved skill");
        let used: Vec<Record> = records.iter().filter(|e| uses(e, orig)).cloned().collect();
        let failed: Vec<Record> = used.iter().filter(|e| flagged_error(e)).cloned().collect();
        let backend = used.last().map_or(ANVIL.to_owned(), |e| e.backend.clone());
        let prompt = improve_prompt(
            orig,
            turns,
            errors,
            &skill.body,
            last(&failed, TEACHER_SAMPLE_TURNS),
        );
        let answer = self.teach(&backend, prompt, false).await?;
        let next = version + 1;
        let name = unique_name(&self.dir, &format!("{orig}-v{next}"));
        if !write_draft(&self.dir, &name, &answer, "experience", None, &[]) {
            return None;
        }
        let path = self.dir.join(&name).join("SKILL.md");
        let tagged = std::fs::read_to_string(&path).and_then(|text| {
            let text = set_field(&text, "replaces", orig);
            write_atomic(&path, &set_field(&text, "version", &next.to_string()))
        });
        if let Err(error) = tagged {
            tracing::error!(name, %error, "learning: v2 draft not tagged");
            return None;
        }
        self.mark_learned(&signature, &name, None);
        Some(t!(
            th: format!(
                "📝 skill `{orig}` ล้มเหลว {errors}/{turns} เทิร์นที่ใช้มัน — สร้าง draft v{next} (`{name}`) ให้แล้ว ตรวจ + `!skill approve {name}` (จะแทนที่ตัวเดิม)"
            ),
            en: format!(
                "📝 skill `{orig}` failed {errors}/{turns} turns that used it — created draft v{next} (`{name}`); review it and `!skill approve {name}` (it replaces the original)"
            )
        ))
    }
}

/// `_success_already_learned`: the same signature, or a learned win whose tokens overlap.
fn success_already_learned(cluster: &Cluster, learned: &[(String, Option<String>)]) -> bool {
    let signature = cluster.signature();
    learned.iter().any(|(s, tokens)| {
        *s == signature
            || (s.starts_with("success|")
                && tokens.as_deref().is_some_and(|t| {
                    let set: BTreeSet<String> = t.split_whitespace().map(str::to_owned).collect();
                    jaccard(&set, &cluster.tokens) >= SUCCESS_SIMILARITY
                }))
    })
}

/// `bg:auto-learning`: runs after the experience row is written; notices go to `channel`.
pub async fn after_turn(learning: Arc<Learning>, out: Out, channel: u64, error: bool) {
    for notice in learning.auto(error).await {
        tracing::info!(channel, "learning: notice posted");
        for chunk in chunk_text(&notice, DISCORD_CHUNK_SIZE) {
            let message = Message {
                content: chunk,
                ..Message::default()
            };
            if let Err(error) = out.send(Id::new(channel), &message).await {
                tracing::warn!(channel, %error, "learning: notice not sent");
            }
        }
    }
}

// ── !skill judge | approve | reject ─────────────────────────────────

/// `!skill judge <name>`: advisory review of a draft against its own test cases.
pub async fn judge<H: Host>(skills: &Skills, host: &H, rest: &str) {
    let name = rest.split_whitespace().next().unwrap_or("").to_lowercase();
    if name.is_empty() {
        host.say(t!(
            th: "ใช้: `!skill judge <name>` — ให้ backend รีวิว draft เทียบ test case ของมันเอง (ไม่อนุมัติให้)",
            en: "Usage: `!skill judge <name>` — have the backend review a draft against its own test cases (it does not approve)"
        ))
        .await;
        return;
    }
    let Some(skill) = skills.library.load(&name) else {
        host.say(&t!(
            th: format!("❌ ไม่เจอ skill `{name}`"),
            en: format!("❌ Skill `{name}` not found")
        ))
        .await;
        return;
    };
    if !skill.is_draft() {
        tracing::info!(name, "learning: judge refused, not a draft");
        let current = status(&skill.meta);
        host.say(&t!(
            th: format!("ℹ️ judge รีวิวได้แค่ skill draft — `{name}` สถานะ `{current}`"),
            en: format!("ℹ️ judge can only review skill drafts — `{name}` has status `{current}`")
        ))
        .await;
        return;
    }
    let cases = skill_test_cases(&skill.meta);
    if cases.is_empty() {
        host.say(&t!(
            th: format!("ℹ️ skill `{name}` ไม่มี `test_cases:` — judge ไม่มีอะไรให้เทียบ (draft ที่ระบบสร้างเองจะมีให้อัตโนมัติ)"),
            en: format!("ℹ️ skill `{name}` has no `test_cases:` — judge has nothing to compare against (drafts the system creates get them automatically)")
        ))
        .await;
        return;
    }
    let (Some(learning), Some(dir)) = (skills.learning(), skills.library.dir()) else {
        tracing::warn!(name, "learning: judge skipped, learning not wired");
        host.say(&t!(
            th: format!("❌ judge `{name}` ไม่สำเร็จ — ดู log"),
            en: format!("❌ judge on `{name}` failed — see the log")
        ))
        .await;
        return;
    };
    if learning.limiter.limited(LEARNING_CHANNEL, JUDGE_RATE_LIMIT) {
        tracing::info!(name, "learning: judge rate-limited");
        host.say(t!(
            th: "รอสักครู่ — judge เพิ่งรันไป (rate limit)",
            en: "Hold on — judge just ran (rate limit)"
        ))
        .await;
        return;
    }
    let n = cases.len().min(JUDGE_MAX_CASES);
    host.say(&t!(
        th: format!("⏳ กำลังให้ backend รีวิว `{name}` เทียบ {n} test case..."),
        en: format!("⏳ Asking the backend to review `{name}` against {n} test case(s)...")
    ))
    .await;
    let (teacher, dir, who) = (learning.teacher.clone(), dir.to_path_buf(), name.clone());
    let verdict = tokio::task::spawn_blocking(move || run_judge(&dir, &who, teacher.as_ref()))
        .await
        .ok()
        .flatten();
    let Some((verdict, reason)) = verdict else {
        host.say(&t!(
            th: format!("❌ judge `{name}` ไม่สำเร็จ — ดู log"),
            en: format!("❌ judge on `{name}` failed — see the log")
        ))
        .await;
        return;
    };
    let icon = match verdict.as_str() {
        "pass" => "✅",
        "reject" => "❌",
        _ => "⚠️",
    };
    let reason = if reason.is_empty() {
        t!(th: "(ไม่มีเหตุผลกำกับ)", en: "(no reason given)").to_owned()
    } else {
        reason
    };
    host.say(&t!(
        th: format!(
            "{icon} VERDICT: {verdict} — {reason}\nเป็นความเห็นเท่านั้น ยังต้อง `!skill approve {name}` เองถึงจะใช้ได้"
        ),
        en: format!(
            "{icon} VERDICT: {verdict} — {reason}\nThis is an opinion only; you still have to run `!skill approve {name}` yourself before it is used"
        )
    ))
    .await;
}

fn status(meta: &BTreeMap<String, String>) -> String {
    meta.get("status")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "active".to_owned())
}

/// `!skill approve <name>`: draft -> active; a draft with `replaces: <orig>` takes the
/// original's place (rename swap with rollback, no leftover dirs).
pub async fn approve<H: Host>(skills: &Skills, host: &H, rest: &str) {
    let name = rest.split_whitespace().next().unwrap_or("").to_lowercase();
    if name.is_empty() {
        host.say(t!(
            th: "ใช้: `!skill approve <name>` — เลื่อน skill draft ขึ้นเป็น active",
            en: "Usage: `!skill approve <name>` — promote a skill draft to active"
        ))
        .await;
        return;
    }
    let Some(skill) = skills.library.load(&name) else {
        host.say(&t!(
            th: format!("❌ ไม่เจอ skill `{name}`"),
            en: format!("❌ Skill `{name}` not found")
        ))
        .await;
        return;
    };
    if !skill.is_draft() {
        let current = status(&skill.meta);
        host.say(&t!(
            th: format!("ℹ️ skill `{name}` ไม่ได้เป็น draft (สถานะปัจจุบัน: `{current}`)"),
            en: format!("ℹ️ skill `{name}` is not a draft (current status: `{current}`)")
        ))
        .await;
        return;
    }
    let Some(dir) = skills.library.dir() else {
        host.say(&t!(
            th: format!("❌ เขียนไฟล์ skill `{name}` ไม่สำเร็จ"),
            en: format!("❌ Could not write the file of skill `{name}`")
        ))
        .await;
        return;
    };
    let path = dir.join(&name).join("SKILL.md");
    let written = std::fs::read_to_string(&path)
        .and_then(|text| write_atomic(&path, &set_field(&text, "status", "active")));
    if let Err(error) = written {
        tracing::error!(name, %error, "learning: approve not written");
        host.say(&t!(
            th: format!("❌ เขียนไฟล์ skill `{name}` ไม่สำเร็จ"),
            en: format!("❌ Could not write the file of skill `{name}`")
        ))
        .await;
        return;
    }
    let orig = skill
        .meta
        .get("replaces")
        .map(|s| s.trim().to_lowercase())
        .filter(|o| valid_name(o) && *o != name && dir.join(o).is_dir());
    let Some(orig) = orig else {
        tracing::info!(name, "learning: draft approved");
        host.say(&t!(
            th: format!(
                "✅ อนุมัติ skill `{name}` แล้ว — พร้อมใช้ (`!skill on {name}` หรือ `!skill {name}`)"
            ),
            en: format!(
                "✅ Approved skill `{name}` — ready to use (`!skill on {name}` or `!skill {name}`)"
            )
        ))
        .await;
        return;
    };
    match swap(dir, &orig, &name) {
        Ok(()) => {
            tracing::info!(orig, name, "learning: v2 approved, original replaced");
            host.say(&t!(
                th: format!(
                    "✅ อนุมัติ v2 ของ skill `{orig}` แล้ว — แทนที่ตัวเดิมแล้ว (ใช้ชื่อเดิมได้เลย: `!skill on {orig}`)"
                ),
                en: format!(
                    "✅ Approved v2 of skill `{orig}` — it replaced the original (use the original name: `!skill on {orig}`)"
                )
            ))
            .await;
        }
        Err(error) => {
            tracing::error!(orig, name, %error, "learning: v2 swap failed, original kept");
            host.say(&t!(
                th: format!(
                    "❌ แทนที่ skill `{orig}` ไม่สำเร็จ — ตัวเดิมยังอยู่ ส่วน `{name}` อนุมัติแล้วในชื่อของมันเอง"
                ),
                en: format!(
                    "❌ Could not replace skill `{orig}` — the original is kept, and `{name}` was approved under its own name"
                )
            ))
            .await;
        }
    }
}

/// `orig` -> hidden backup, `new` -> `orig`, backup removed; a failed second rename restores.
fn swap(dir: &Path, orig: &str, new: &str) -> std::io::Result<()> {
    let backup = dir.join(format!(".{orig}.bak"));
    if backup.exists() {
        std::fs::remove_dir_all(&backup)?;
    }
    std::fs::rename(dir.join(orig), &backup)?;
    if let Err(error) = std::fs::rename(dir.join(new), dir.join(orig)) {
        if let Err(undo) = std::fs::rename(&backup, dir.join(orig)) {
            tracing::error!(orig, %undo, "learning: swap rollback failed, original is in the backup dir");
        }
        return Err(error);
    }
    if let Err(error) = std::fs::remove_dir_all(&backup) {
        tracing::warn!(orig, %error, "learning: swap backup not removed");
    }
    Ok(())
}

/// `!skill reject <name>`: deletes a draft (never an active skill).
pub async fn reject<H: Host>(skills: &Skills, host: &H, rest: &str) {
    let name = rest.split_whitespace().next().unwrap_or("").to_lowercase();
    if name.is_empty() {
        host.say(t!(
            th: "ใช้: `!skill reject <name>` — ลบ skill draft ทิ้ง",
            en: "Usage: `!skill reject <name>` — delete a skill draft"
        ))
        .await;
        return;
    }
    let Some(skill) = skills.library.load(&name) else {
        host.say(&t!(
            th: format!("❌ ไม่เจอ skill `{name}`"),
            en: format!("❌ Skill `{name}` not found")
        ))
        .await;
        return;
    };
    let dir = skills.library.dir().filter(|_| skill.is_draft());
    let Some(dir) = dir else {
        host.say(&t!(
            th: format!("ℹ️ `{name}` ไม่ใช่ draft — ลบได้แค่ draft (กันลบ skill ที่ใช้งานอยู่)"),
            en: format!("ℹ️ `{name}` is not a draft — only drafts can be deleted (this protects skills in use)")
        ))
        .await;
        return;
    };
    match std::fs::remove_dir_all(dir.join(&name)) {
        Ok(()) => {
            tracing::info!(name, "learning: draft rejected");
            host.say(&t!(
                th: format!("🗑️ ลบ skill draft `{name}` ทิ้งแล้ว"),
                en: format!("🗑️ Deleted skill draft `{name}`")
            ))
            .await;
        }
        Err(error) => {
            tracing::error!(name, %error, "learning: draft not removed");
            host.say(&t!(
                th: format!("❌ ลบ skill `{name}` ไม่สำเร็จ"),
                en: format!("❌ Could not delete skill `{name}`")
            ))
            .await;
        }
    }
}
