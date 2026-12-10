//! `SAENGHARNESS_OBS` marker: one self-written observation per turn (docs/designs/obs-marker.md).

use crate::curated::{MarkerAt, json_object_after, take_markers};
use crate::experience::trace::{ToolCall, touched_paths};
use crate::store::{
    self, NewObservation, NewSummary, NewToolUse, NewUserPrompt, cap_chars, memory_session_id,
    now_ms, strip_tags,
};
use rusqlite::Connection;
use serde_json::{Map, Value};
use unicode_segmentation::UnicodeSegmentation;

/// The marker word; only a whole line starting with it is taken.
pub const MARKER: &str = "SAENGHARNESS_OBS";

/// Session-block instruction (English: prompts to backends never follow the UI language).
pub const MARKER_FORMAT: &str = "End a turn that changed or learned something with one line: SAENGHARNESS_OBS {\"title\": \"<= 80 chars\", \"type\": \"bugfix|feature|refactor|change|discovery|decision|security_alert|security_note\", \"summary\": \"<= 400 chars\", \"facts\": [\"<= 5 short facts\"], \"files\": [\"paths\"]}; skip it on a turn that only chats or reads.";

const TYPES: [&str; 8] = [
    "bugfix",
    "feature",
    "refactor",
    "change",
    "discovery",
    "decision",
    "security_alert",
    "security_note",
];
const TITLE_CHARS: usize = 80;
const SUMMARY_CHARS: usize = 400;
const MAX_FACTS: usize = 5;
const MAX_FILES: usize = 20;

/// A validated marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsFields {
    pub title: String,
    pub obs_type: String,
    pub summary: String,
    pub facts: Vec<String>,
    pub files: Vec<String>,
}

/// What a reply's marker held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obs {
    Valid(ObsFields),
    /// Marker line present but unusable; the reason for the log.
    Invalid(String),
    Missing,
}

/// `(clean reply, marker)`: marker lines removed from the text; the last one wins.
pub fn take_obs(text: &str) -> (String, Obs) {
    let (clean, payloads) = take_markers(text, MARKER, MarkerAt::LineStart);
    let Some(last) = payloads.last() else {
        return (clean, Obs::Missing);
    };
    let obs = match json_object_after(last) {
        Some(map) => validate(&map),
        None => Obs::Invalid("no JSON object after the marker".into()),
    };
    (clean, obs)
}

fn text_field(map: &Map<String, Value>, key: &str, cap: usize, single_line: bool) -> String {
    // silent-ok: Option, a missing or non-string field is empty and reported as Invalid by validate
    let raw = map.get(key).and_then(Value::as_str).unwrap_or_default();
    let text = strip_tags(raw);
    if single_line {
        return cut(&one_line(&text), cap);
    }
    cut(text.trim(), cap)
}

/// Any whitespace run (`\r\n\t` included) becomes one space; trimmed. A title is one line:
/// a newline would split a context row.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// First `cap` grapheme clusters (a base char never loses its combining marks).
fn cut(text: &str, cap: usize) -> String {
    text.graphemes(true).take(cap).collect()
}

/// `text` kept whole when within `max` chars, else 60% head + `[... N chars ...]` + 30% tail
/// (N = dropped chars), cut on grapheme boundaries.
fn head_tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let g: Vec<&str> = text.graphemes(true).collect();
    let total: usize = g.iter().map(|s| s.chars().count()).sum();
    if total <= max {
        return text.to_owned();
    }
    let (mut head, mut tail) = (String::new(), String::new());
    let (mut h, mut t) = (0, 0);
    let (head_cap, tail_cap) = (max * 6 / 10, max * 3 / 10);
    let mut i = 0;
    while i < g.len() && h + g[i].chars().count() <= head_cap {
        h += g[i].chars().count();
        head.push_str(g[i]);
        i += 1;
    }
    let mut j = g.len();
    while j > i && t + g[j - 1].chars().count() <= tail_cap {
        j -= 1;
        t += g[j].chars().count();
        tail.insert_str(0, g[j]);
    }
    format!("{head}[... {} chars ...]{tail}", total - h - t)
}

/// `data:<mime>;base64,<payload>` URLs and bare base64 runs over 1,024 chars become
/// `<elided N bytes>` (N = payload chars). Linear regex; hex hashes and words are too short or
/// hold other chars.
fn elide_payloads(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"data:[A-Za-z0-9.+-]+/[A-Za-z0-9.+-]+;base64,([A-Za-z0-9+/=]+)|[A-Za-z0-9+/]{1025,}={0,2}",
        )
        .expect("static elision regex")
    });
    re.replace_all(text, |c: &regex::Captures<'_>| {
        let payload = c.get(1).map_or(&c[0], |m| m.as_str());
        format!("<elided {} bytes>", payload.chars().count())
    })
    .into_owned()
}

fn list_field(map: &Map<String, Value>, key: &str, max: usize, cap: usize) -> Vec<String> {
    let Some(Value::Array(items)) = map.get(key) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .map(|s| cut(strip_tags(s).trim(), cap))
        .filter(|s| !s.is_empty())
        .take(max)
        .collect()
}

fn validate(map: &Map<String, Value>) -> Obs {
    let title = text_field(map, "title", TITLE_CHARS, true);
    if title.is_empty() {
        return Obs::Invalid("title missing or empty".into());
    }
    let summary = text_field(map, "summary", SUMMARY_CHARS, false);
    if summary.is_empty() {
        return Obs::Invalid("summary missing or empty".into());
    }
    let kind = map.get("type").and_then(Value::as_str).map(str::trim);
    let obs_type = match kind {
        Some(k) if TYPES.contains(&k) => k,
        _ => "change",
    };
    Obs::Valid(ObsFields {
        title,
        obs_type: obs_type.to_owned(),
        summary,
        facts: list_field(map, "facts", MAX_FACTS, SUMMARY_CHARS),
        files: list_field(map, "files", MAX_FILES, 300),
    })
}

/// One finished turn to store (docs/designs/obs-marker.md, Capture).
pub struct TurnRecord<'a> {
    pub job: &'a str,
    /// The backend id (`""` = unknown, logged as `-`).
    pub backend: &'a str,
    /// The model name (`""` = unknown, logged as `-`).
    pub model: &'a str,
    /// The Discord channel id, as text.
    pub channel: &'a str,
    /// The repo key (`""` = no repo bound).
    pub project: &'a str,
    pub cwd: Option<&'a str>,
    pub prompt: &'a str,
    /// The turn's reply with the marker line already stripped.
    pub result: &'a str,
    pub error: bool,
    /// The turn's tool calls, oldest first.
    pub calls: &'a [ToolCall],
    pub obs: &'a Obs,
    /// Cap of the final answer inside a raw record (`keys::MEMORY_TURN_TEXT_CHARS`).
    pub turn_text_chars: usize,
}

/// What [`record_turn`] stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub session: String,
    /// `valid`, `invalid` or `missing`, or `skipped` when nothing was stored.
    pub marker: &'static str,
    pub obs_id: Option<i64>,
}

const PROMPT_CAP: usize = 4000;
const REQUEST_CAP: usize = 300;
const RAW_PROMPT_CAP: usize = 600;

fn raw_narrative(t: &TurnRecord<'_>) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for call in t.calls {
        match counts.iter_mut().find(|(n, _)| *n == call.tool_name) {
            Some(entry) => entry.1 += 1,
            None => counts.push((&call.tool_name, 1)),
        }
    }
    let tools: Vec<String> = counts.iter().map(|(n, c)| format!("{n} x{c}")).collect();
    let outcome = if t.error { "error" } else { "done" };
    format!(
        "{}\nTools: {}\n{}\nOutcome: {outcome}",
        cut(t.prompt.trim(), RAW_PROMPT_CAP),
        tools.join(", "),
        head_tail(t.result.trim(), t.turn_text_chars)
    )
}

fn tool_text(v: &Value) -> String {
    let text = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    elide_payloads(&text)
}

fn dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

/// Memory-lookup tools: never recorded (their own lookups are not repo knowledge); fixed.
const RETRIEVAL_TOOLS: [&str; 3] = ["mem_search", "outline", "unfold"];

/// `true` when a call of `name` is not recorded: a `skip` entry (`[memory] skip_tools`, case-
/// insensitive, full name) or a memory-retrieval tool with or without an MCP prefix
/// (`repo-memory__mem_search`, `mcp__repo-memory__mem_search`).
pub fn is_tool_skipped(name: &str, skip: &[String]) -> bool {
    let lower = name.trim().to_lowercase();
    let bare = lower.rsplit("__").next().unwrap_or(&lower);
    RETRIEVAL_TOOLS.contains(&bare) || skip.iter().any(|s| s.trim().to_lowercase() == lower)
}

/// Compiles `[memory] skip_bash_patterns`; an invalid regex logs WARN and is ignored.
pub fn compile_skip_patterns(patterns: &[String]) -> Vec<regex::Regex> {
    patterns
        .iter()
        .filter_map(|p| match regex::Regex::new(p) {
            Ok(re) => Some(re),
            Err(err) => {
                tracing::warn!(op = "memory.skip_bash", pattern = %p, err = %err, "memory-obs: invalid skip pattern ignored");
                None
            }
        })
        .collect()
}

/// The command split on `&&`, `||`, `&`, `;`, `|` and newline outside quotes. `None` = do not
/// split (`$`, backtick, backslash, redirect, subshell or an unbalanced quote): test it whole.
pub fn shell_segments(cmd: &str) -> Option<Vec<&str>> {
    if cmd.contains(['$', '`', '\\', '<', '>', '(', ')']) {
        return None;
    }
    let (mut quote, mut start) = (None, 0);
    let mut out = Vec::new();
    for (i, c) in cmd.char_indices() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            (None, '&' | '|' | ';' | '\n') => {
                out.push(&cmd[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return None;
    }
    out.push(&cmd[start..]);
    Some(out)
}

/// `true` when the shell `cmd` is skipped: every segment (or the whole command, see
/// [`shell_segments`]) matches one of `patterns`.
pub fn shell_skipped(cmd: &str, patterns: &[regex::Regex]) -> bool {
    let hit = |s: &str| patterns.iter().any(|re| re.is_match(s));
    match shell_segments(cmd) {
        Some(parts) => {
            let parts: Vec<&str> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
            !parts.is_empty() && parts.iter().all(|p| hit(p))
        }
        None => hit(cmd),
    }
}

/// A shell tool call (`run_terminal_command`, `Bash`) whose `command` is skipped.
pub fn call_shell_skipped(call: &ToolCall, patterns: &[regex::Regex]) -> bool {
    let name = call.tool_name.to_lowercase();
    (name == "run_terminal_command" || name == "bash")
        && call
            .tool_input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|c| shell_skipped(c, patterns))
}

/// Case-insensitive glob (`*` any run, `?` one char) over the whole text.
fn glob_match(glob: &str, text: &str) -> bool {
    let (g, t): (Vec<char>, Vec<char>) = (
        glob.to_lowercase().chars().collect(),
        text.to_lowercase().chars().collect(),
    );
    let (mut gi, mut ti, mut star) = (0, 0, None);
    while ti < t.len() {
        if gi < g.len() && g[gi] == '*' {
            star = Some((gi, ti));
            gi += 1;
        } else if gi < g.len() && (g[gi] == '?' || g[gi] == t[ti]) {
            gi += 1;
            ti += 1;
        } else if let Some((sg, st)) = star {
            gi = sg + 1;
            star = Some((sg, st + 1));
            ti = st + 1;
        } else {
            return false;
        }
    }
    g[gi..].iter().all(|&c| c == '*')
}

/// `true` when an `[memory] exclude_projects` glob matches the repo key or the repo path (`\\`
/// read as `/`).
pub fn project_excluded(globs: &[String], project: &str, path: Option<&str>) -> bool {
    let path = path.map(|p| p.replace('\\', "/"));
    globs.iter().any(|g| {
        let g = g.trim();
        !g.is_empty()
            && (glob_match(g, project) || path.as_deref().is_some_and(|p| glob_match(g, p)))
    })
}

/// Opens the turn's session, stores the prompt, the observation (marker or raw record) with its
/// summary row, and one `tool_uses` row per call, in one transaction. Logs
/// `op=memory.obs`; a failed transaction logs `op=memory.obs.record` and returns the error.
pub fn record_turn(conn: &mut Connection, t: &TurnRecord<'_>) -> rusqlite::Result<Recorded> {
    let session = memory_session_id(t.channel, t.project);
    // Private-only prompt: the whole turn stays out of repo memory.
    if !t.prompt.trim().is_empty() && strip_tags(t.prompt).trim().is_empty() {
        tracing::info!(
            op = "memory.obs", marker = "skipped", reason = "private", job = %t.job,
            backend = dash(t.backend), model = dash(t.model), "memory-obs: private-only prompt not recorded"
        );
        return Ok(Recorded {
            session,
            marker: "skipped",
            obs_id: None,
        });
    }
    let prompt = cap_chars(t.prompt, PROMPT_CAP);
    let (read, modified) = touched_paths(t.calls);
    let now = now_ms();
    let stored = common::store::write(conn, |tx| {
        store::create_session_in(tx, &session, &session, t.project, Some(&prompt))?;
        let prompt_number: i64 = tx.query_row(
            "SELECT COUNT(*) + 1 FROM user_prompts WHERE memory_session_id = ?1",
            [&session],
            |r| r.get(0),
        )?;
        store::insert_user_prompt_in(
            tx,
            &NewUserPrompt {
                content_session_id: session.clone(),
                memory_session_id: session.clone(),
                project: t.project.to_owned(),
                prompt_number,
                prompt_text: prompt.clone(),
                created_at_epoch: Some(now),
            },
        )?;
        tx.execute(
            "UPDATE sessions SET status = 'active' WHERE memory_session_id = ?1",
            [&session],
        )?;
        let base = NewObservation {
            memory_session_id: session.clone(),
            project: t.project.to_owned(),
            files_read: read.clone(),
            prompt_number,
            created_at_epoch: Some(now),
            ..Default::default()
        };
        let (marker, new_obs) = match t.obs {
            Obs::Valid(f) => (
                "valid",
                Some(NewObservation {
                    obs_type: f.obs_type.clone(),
                    title: f.title.clone(),
                    narrative: Some(f.summary.clone()),
                    facts: f.facts.clone(),
                    files_modified: f.files.clone(),
                    ..base
                }),
            ),
            other if !t.calls.is_empty() => (
                if matches!(other, Obs::Invalid(_)) {
                    "invalid"
                } else {
                    "missing"
                },
                Some(NewObservation {
                    obs_type: "change".into(),
                    title: one_line(&cut(
                        t.prompt.trim().lines().next().unwrap_or(""),
                        TITLE_CHARS,
                    )),
                    narrative: Some(raw_narrative(t)),
                    files_modified: modified.clone(),
                    ..base
                }),
            ),
            _ => ("skipped", None),
        };
        let mut obs_id = None;
        let mut merged = false;
        if let Some(new_obs) = &new_obs {
            // Only marker rows merge across sessions; a raw record's title is a prompt line.
            let is_marker = marker == "valid";
            if is_marker {
                obs_id = crate::dedup::merge_in(tx, new_obs, now / 1000, MAX_FACTS, MAX_FILES)?;
                merged = obs_id.is_some();
            }
            if obs_id.is_none() {
                obs_id = store::insert_observation_keyed(tx, new_obs, is_marker)?.map(|(id, _)| id);
            }
        }
        if let Obs::Valid(f) = t.obs {
            store::insert_summary_in(
                tx,
                &NewSummary {
                    memory_session_id: session.clone(),
                    project: t.project.to_owned(),
                    request: Some(cap_chars(t.prompt, REQUEST_CAP)),
                    completed: Some(f.summary.clone()),
                    files_read: read.clone(),
                    files_edited: f.files.clone(),
                    prompt_number,
                    created_at_epoch: Some(now),
                    ..Default::default()
                },
            )?;
        }
        for (i, c) in t.calls.iter().enumerate() {
            let id = if c.tool_use_id.is_empty() {
                format!("{session}-{prompt_number}-{i}")
            } else {
                c.tool_use_id.clone()
            };
            store::insert_tool_use_in(
                tx,
                &NewToolUse {
                    tool_use_id: id,
                    content_session_id: session.clone(),
                    memory_session_id: session.clone(),
                    project: t.project.to_owned(),
                    tool_name: c.tool_name.clone(),
                    tool_input: tool_text(&c.tool_input),
                    tool_response: head_tail(
                        &tool_text(&c.tool_response),
                        // room for the marker: `clean` caps head-only at FIELD_MAX_CHARS
                        store::FIELD_MAX_CHARS - 40,
                    ),
                    cwd: t.cwd.map(str::to_owned),
                    prompt_number,
                    observation_id: None,
                    created_at_epoch: Some(now),
                },
            )?;
        }
        tx.execute(
            "INSERT INTO obs_outcomes (day, backend, model, outcome, count) VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT (day, backend, model, outcome) DO UPDATE SET count = count + 1",
            rusqlite::params![
                chrono::Utc::now().format("%Y-%m-%d").to_string(),
                dash(t.backend),
                dash(t.model),
                marker
            ],
        )?;
        Ok((marker, obs_id, merged))
    });
    match stored {
        Ok((marker, obs_id, merged)) => {
            if merged {
                tracing::info!(
                    op = "memory.obs", marker, dedup = "merged", obs_id = obs_id.unwrap_or(-1),
                    session = %session, "memory-obs: merged into existing observation"
                );
            }
            let reason = match t.obs {
                Obs::Invalid(r) => r.as_str(),
                _ if marker == "skipped" => "chat-only turn",
                _ => "",
            };
            tracing::info!(
                op = "memory.obs", marker, reason, job = %t.job,
                backend = dash(t.backend), model = dash(t.model), session = %session,
                obs_id = obs_id.unwrap_or(-1), "memory-obs: turn recorded"
            );
            Ok(Recorded {
                session,
                marker,
                obs_id,
            })
        }
        Err(error) => {
            tracing::error!(
                op = "memory.obs.record", job = %t.job, backend = dash(t.backend),
                model = dash(t.model), session = %session, err = %error,
                "memory-obs: turn not recorded"
            );
            Err(error)
        }
    }
}
