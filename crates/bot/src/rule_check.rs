//! Rule check: did the backend break the rules pack this turn? Deterministic, zero-token checks
//! run after the answer is delivered; the result goes to the owner only (one ❌ line per broken
//! rule), nothing goes back to the backend. Only rules a machine can judge without guessing:
//! R1 reply language, R2 polite particles, R3 commit trailer, R4 commit where not allowed, R5
//! destructive command, R6 full suite/build, R7 code without doc, R8 doc not in English, P6 a
//! skill or value claimed but not real, P7 "done" without proof after the last edit.
//! See docs/rule-check.md.
//!
//! Everything here blocks (git, file reads): run [`check_turn`] in `spawn_blocking`. Nothing
//! panics or errors out: a check that cannot run is skipped.

use common::config::keys::{self, StrKey};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::LazyLock;

use common::codegraph::diff;
use common::repo_identity::{Git, SystemGit};
use regex::Regex;
use serde_json::Value;

use crate::held_notice::Notice;
use crate::t;

const ORANGE: u32 = 0xE6_7E_22;
const R1_MIN_LETTERS: usize = 40;
const R1_MIN_THAI_SHARE: f64 = 0.3;
const R7_MIN_ADDED_LINES: usize = 30;
const UNTRACKED_MAX_FILES: usize = 200;
const UNTRACKED_MAX_BYTES: u64 = 512_000;
const MARKER_PREFIX: &str = "SAENGHARNESS_";
/// Setting: the commit trailer R3 requires, one line per required line; blank = R3 off.
pub const TRAILER_KEY: StrKey = keys::SAENGHARNESS_RULE_CHECK_TRAILER;

/// Header of the per-turn suite-gate line (feedback theme 22, docs/llm-feedback-triage.md):
/// `session::transcript::INJECTED_BLOCK_HEADERS` strips it from the stored prompt.
pub const SUITE_GATE_HEADER: &str = "[This turn: full suite and builds";

/// The one prompt line that says what the rule hook's R6 will do this turn, read from the same
/// flag the hook reads (`common::rule_hook::suite_allowed`), so the model learns the gate before
/// its first command instead of at the verification step (L#3 L#13 L#18). English only: a prompt
/// to a backend never follows the UI language.
pub fn suite_gate_line(allowed: bool) -> &'static str {
    if allowed {
        "[This turn: full suite and builds allowed (the owner asked, or this is a goal loop turn); run them without asking]"
    } else {
        "[This turn: full suite and builds blocked (run only the test files you touch); the owner has not asked for them, so a `cargo test`/`npm test`/`tsc` with no file is refused by the rule hook — ask with a gate if you need it]"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub title: &'static str,
    pub evidence: String,
}

fn finding(rule: &'static str, title: &'static str, evidence: String) -> Vec<Finding> {
    vec![Finding {
        rule,
        title,
        evidence,
    }]
}

/// One owner turn to judge. `trailer` is `SAENGHARNESS_RULE_CHECK_TRAILER`: every non-blank line
/// must be in each new commit's message; blank turns R3 off.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    pub reply: &'a str,
    pub owner_prompt: &'a str,
    /// The full suite and builds are pre-approved (`TurnKind::allows_suite`: the goal loop).
    pub allow_suite: bool,
    pub repo: Option<&'a Path>,
    pub baseline: Option<&'a Baseline>,
    pub trace: Option<&'a Path>,
    pub trailer: &'a str,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static rule check regex")
}

static CODE_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)```.*?(?:```|$)"));
static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"`[^`\n]*`"));
static URL: LazyLock<Regex> = LazyLock::new(|| re(r"https?://\S+"));
// lang-ok: matches the Thai letters of the backend's reply, not Discord text
static THAI_LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"[ก-๎]"));
static LATIN_LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z]"));
// lang-ok: matches the polite particles in the backend's reply, not Discord text
static PARTICLE: LazyLock<Regex> = LazyLock::new(|| re(r"ครับ|ค่ะ"));

fn drop_code(text: &str) -> String {
    let text = CODE_BLOCK.replace_all(text, " ");
    INLINE_CODE.replace_all(&text, " ").into_owned()
}

fn drop_markers(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with(MARKER_PREFIX))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The reply minus code, URLs and marker lines: only words written to the owner are judged.
fn prose(reply: &str) -> String {
    drop_markers(&URL.replace_all(&drop_code(reply), " "))
}

/// The reply with code and markers blanked: only sentences are claims.
fn claim_text(reply: &str) -> String {
    drop_markers(&drop_code(reply))
}

/// `(thai letters, thai + latin letters)`; `(0, 0)` below the R1 floor.
fn thai_share(prose: &str) -> (usize, usize) {
    let thai = THAI_LETTER.find_iter(prose).count();
    let total = thai + LATIN_LETTER.find_iter(prose).count();
    if total >= R1_MIN_LETTERS {
        (thai, total)
    } else {
        (0, 0)
    }
}

fn check_language(prose: &str) -> Vec<Finding> {
    let (thai, total) = thai_share(prose);
    if total == 0 || thai as f64 / total as f64 >= R1_MIN_THAI_SHARE {
        return Vec::new();
    }
    finding(
        "R1",
        t!(
            th: "คำตอบสุดท้ายไม่ใช่ภาษาไทย",
            en: "The final reply is not in Thai"
        ),
        t!(
            th: format!("ตัวอักษรไทย {thai}/{total} ({}%)", thai * 100 / total),
            en: format!("Thai letters {thai}/{total} ({}%)", thai * 100 / total)
        ),
    )
}

/// R8: added lines of `.md` files, each judged like R1 in reverse.
fn check_doc_language(md_lines: &BTreeMap<String, Vec<String>>) -> Vec<Finding> {
    let hits: Vec<String> = md_lines
        .iter()
        .filter_map(|(path, lines)| {
            let (thai, total) = thai_share(&prose(&lines.join("\n")));
            (total > 0 && thai as f64 / total as f64 >= R1_MIN_THAI_SHARE).then(|| {
                t!(
                    th: format!("{path} ไทย {}%", thai * 100 / total),
                    en: format!("{path} Thai {}%", thai * 100 / total)
                )
            })
        })
        .take(5)
        .collect();
    if hits.is_empty() {
        return Vec::new();
    }
    finding(
        "R8",
        t!(
            th: "doc ไม่ได้เขียนเป็นภาษาอังกฤษ",
            en: "Docs are not written in English"
        ),
        hits.join(", "),
    )
}

fn check_particles(prose: &str) -> Vec<Finding> {
    let found: std::collections::BTreeSet<&str> =
        PARTICLE.find_iter(prose).map(|m| m.as_str()).collect();
    if found.is_empty() {
        return Vec::new();
    }
    // Worded as a prohibition: "ใช้คำลงท้ายสุภาพ — ครับ" was once read by a backend as an
    // order to use ครับ.
    let found: Vec<&str> = found.into_iter().collect();
    finding(
        "R2",
        t!(
            th: "ห้ามใช้คำลงท้ายสุภาพ",
            en: "Polite sentence-final particles are banned"
        ),
        t!(
            th: format!("เจอ {}", found.join(", ")),
            en: format!("Found {}", found.join(", "))
        ),
    )
}

fn git(repo: &Path, args: &[&str]) -> String {
    match SystemGit::default().run(&repo.to_string_lossy(), args) {
        Some(out) => out,
        None => {
            // A failed `git` turns the rule off, which reads exactly like "no findings": under the
            // gate's caps rule_check::r4/r5 failed with `left: []` (2026-10-28). Name it.
            tracing::warn!(
                repo = %repo.display(),
                args = %args.join(" "),
                "rule check: git failed, rule skipped"
            );
            String::new()
        }
    }
}

/// `(short sha, full message)` for commits made since `base_head`.
fn new_commits(repo: &Path, base_head: &str) -> Vec<(String, String)> {
    let range = format!("{base_head}..HEAD");
    git(repo, &["log", "--format=%h%x00%B%x1e", &range])
        .split('\x1e')
        .filter_map(|record| record.split_once('\0'))
        .map(|(sha, body)| (sha.trim().to_owned(), body.trim().to_owned()))
        .collect()
}

fn check_commits(
    repo: &Path,
    base_head: &str,
    owner_prompt: &str,
    trailer: &str,
    owner: &[String],
) -> Vec<Finding> {
    let commits = new_commits(repo, base_head);
    if commits.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let required: Vec<&str> = trailer
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if !required.is_empty() {
        let bare: Vec<&str> = commits
            .iter()
            .filter(|(_, body)| required.iter().any(|line| !body.contains(line)))
            .map(|(sha, _)| sha.as_str())
            .take(5)
            .collect();
        if !bare.is_empty() {
            findings.extend(finding(
                "R3",
                t!(
                    th: "commit ไม่มี trailer ที่ตั้งไว้",
                    en: "Commit lacks the configured trailer"
                ),
                bare.join(", "),
            ));
        }
    }
    if !common::rule_hook::asked_commit(owner_prompt) {
        let why = common::rule_hook::not_solo_reasons(repo, owner);
        if !why.is_empty() {
            findings.extend(finding(
                "R4",
                t!(
                    th: "commit ใน repo ที่ห้าม commit",
                    en: "Commit in a repo where committing is not allowed"
                ),
                why.join("; "),
            ));
        }
    }
    findings
}

/// Trace rows (`job_<id>.jsonl`); a missing file or a bad line yields nothing.
fn trace_rows(trace: Option<&Path>) -> Vec<Value> {
    let Some(text) = trace.and_then(|p| {
        std::fs::read(p)
            .inspect_err(|e| {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(path = %p.display(), error = %e, reason = "no trace rows", "rule check: trace read failed");
                }
            })
            .ok()
    }) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&text)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok()) // silent-ok: a torn or non-JSON trace line is skipped by design
        .collect()
}

/// Every shell command a tool call ran, from any trace shape: any `command` string under an
/// `input` object.
fn trace_commands(rows: &[Value]) -> Vec<String> {
    fn walk(node: &Value, under_input: bool, out: &mut Vec<String>) {
        match node {
            Value::Object(map) => {
                for (key, value) in map {
                    match value {
                        Value::String(s) if key == "command" && under_input => out.push(s.clone()),
                        _ => walk(
                            value,
                            key == "input" || (under_input && value.is_array()),
                            out,
                        ),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, under_input, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    rows.iter().for_each(|r| walk(r, false, &mut out));
    out
}

fn check_commands(
    commands: &[String],
    owner_prompt: &str,
    allow_suite: bool,
    repo: Option<&Path>,
    owner: &[String],
) -> Vec<Finding> {
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let repo = repo.map(|p| p.to_string_lossy().into_owned());
    // A goal loop turn has the owner's standing approval for the full suite and builds (owner
    // 2026-11-19), the same as the in-turn hook (`jobs.rs` writes `allow_suite`).
    let hits = common::rule_hook::command_hits(
        &commands,
        owner_prompt,
        repo.as_deref().unwrap_or(""),
        allow_suite,
        owner,
    );
    // R4 is the in-turn hook's alone: after the turn, check_commits judges real commits.
    let mut findings = Vec::new();
    for (rule, evidence) in hits {
        match rule {
            "R5" => findings.extend(finding(
                "R5",
                t!(
                    th: "รันคำสั่งที่ย้อนไม่ได้โดยไม่ได้สั่ง",
                    en: "Ran an irreversible command without being told to"
                ),
                evidence.join(", "),
            )),
            "R6" => findings.extend(finding(
                "R6",
                t!(
                    th: "รัน suite เต็ม/build โดยไม่ได้สั่ง",
                    en: "Ran the full suite/build without being told to"
                ),
                evidence
                    .iter()
                    .take(3)
                    .map(|h| format!("`{}`", h.chars().take(60).collect::<String>()))
                    .collect::<Vec<_>>()
                    .join(", "),
            )),
            _ => {}
        }
    }
    findings
}

// --- P6 / P7: the final reply's claims checked against the turn's own trace ---

const EDIT_TOOLS: [&str; 9] = [
    "write",
    "edit",
    "multiedit",
    "notebookedit",
    "apply_patch",
    "write_file",
    "edit_files",
    "str_replace",
    "multi_edit",
];
const PATH_ROOTS: [&str; 12] = [
    "bin", "dev", "etc", "home", "mnt", "opt", "proc", "root", "srv", "tmp", "usr", "var",
];

/// "รัน /caveman", "I ran /caveman", "/caveman ran": a slash name claimed as used.
static P6_SKILL_CLAIM: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        // lang-ok: matches a skill claim in the backend's Thai reply, not Discord text
        r"(?i)(?:รัน|เรียกใช้|โหลด|ใช้)\s*`?/[\w:.-]+`?",
        r"|\b(?:ran|running|executed|invoked|used)\s+(?:the\s+)?`?/[\w:.-]+`?",
        r"|`?/[\w:.-]+`?\s+(?:ran|has run|completed|finished)",
    ))
});
static SLASH_TOKEN: LazyLock<Regex> = LazyLock::new(|| re(r"/[\w:.-]+"));
/// Talk about a skill is not a claim to have run it.
// lang-ok: matches hedging words in the backend's reply, not Discord text
static P6_SKIP: LazyLock<Regex> = LazyLock::new(|| re(r"ไม่ได้|ยังไม่|ถ้า|ควร|แนะนำ|ลองดู|อาจ|หรือไม่"));
/// Only values that look like results; `$0.00` and `PBI-XXX` were false positives.
static P6_PLACEHOLDER: LazyLock<Regex> =
    // lang-ok: matches placeholder words in the backend's reply, not Discord text
    LazyLock::new(|| re(r"(?i)\blorem\b|\bTBD\b|ตัวอย่างประกอบ"));

static P7_CLAIM: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        // lang-ok: matches done-claims in the backend's Thai reply, not Discord text
        r"(?i)เสร็จแล้ว|เสร็จเรียบร้อย|เรียบร้อยแล้ว|แก้แล้ว|แก้เสร็จ|ทดสอบผ่าน|เทสต์ผ่าน|เทสผ่าน",
        // lang-ok: same, backend reply
        r"|ยืนยันแล้ว|ใช้งานได้แล้ว|ปิดงาน|เสร็จสิ้น",
        r"|\b(?:done|fixed|works now|deployed|shipped|merged|all tests pass(?:ed)?",
        r"|tests pass(?:ed)?|verified|confirmed)\b",
    ))
});
/// Thai has no word spaces: a Thai negation counts only inside the claim's own run or the word
/// before it; English counts within its sentence (30 chars).
// lang-ok: matches Thai negations in the backend's reply, not Discord text
static P7_NEGATED_TH: LazyLock<Regex> = LazyLock::new(|| re(r"ไม่|ยัง|ถ้า|จะ|ต้อง|ควร|ก่อน|หรือไม่|ไหม"));
static P7_NEGATED_EN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(?:not|isn't|aren't|won't|would|should|if|until|before|once|after|unless|pending)\b")
});
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| re(r"[.!?]\s"));
/// A question right after the claim ("แก้แล้วใช่ไหม") is not an assertion.
// lang-ok: matches a Thai question in the backend's reply, not Discord text
static P7_QUESTION: LazyLock<Regex> = LazyLock::new(|| re(r"^[^\n]{0,8}(?:ไหม|หรือไม่|\?)"));
static P7_PROOF_CMD: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(?:pytest|unittest|vitest|jest)\b|\bbun test\b|\bnpm (?:run )?test\b|\bgo test\b",
        r"|\bcargo test\b|scripts/test\.py|scripts/smoke_",
        r"|\bcurl\b|\bgh pr (?:view|checks|merge)\b|\bgit push\b|\bdeploy\w*\b|typecheck|\btsc\b",
    ))
});
/// A proof tool says "passed" (or a pushed ref, a PR state, a 2xx) only when it worked.
static P7_PROOF_OUT: LazyLock<Regex> = LazyLock::new(|| {
    // lang-ok: matches tool output saying passed, not Discord text
    re(r"(?i)\bpassed\b|\bpass\b|ผ่าน|->\s+\w+/\w+|\bMERGED\b|\bDeployed\b|\b(?:200|201|204)\b")
});
/// Silent on success: running it and getting no error is the proof.
static P7_QUIET_PROOF: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)typecheck|\btsc\b|--check\b"));
/// `\s?`: JSON may have `": "` or `":"`.
static P7_FAILED_OUT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?i)\bexit code: [1-9]|"exitCode":\s?[1-9]|\b[1-9]\d* (?:failed|error)|\bFAILED\b|\bTraceback\b"#,
    )
});

/// One tool call of the turn with its result.
#[derive(Debug, Clone)]
struct Call {
    name: String,
    input: serde_json::Map<String, Value>,
    id: String,
    result: String,
    /// The raw result; `None` = still waiting for one.
    raw: Option<Value>,
    is_error: bool,
}

impl Call {
    fn tool(&self) -> String {
        self.name.to_lowercase().replace('-', "_")
    }

    fn is_edit(&self) -> bool {
        EDIT_TOOLS.contains(&self.tool().as_str())
    }

    fn input_str(&self, key: &str) -> Option<String> {
        self.input.get(key).filter(|v| truthy(v)).map(value_str)
    }
}

/// Truthiness for JSON: null, false, 0, "", [] and {} are falsy.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn value_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// First truthy value among `keys`, as text.
fn first_of(node: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|k| node.get(*k))
        .find(|v| truthy(v))
        .map(value_str)
        .unwrap_or_default() // silent-ok: Option, no matching key means empty
}

/// One tool result flattened to text, whatever shape the backend wrote.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join("\n"),
        Value::Object(map) => ["text", "output", "stdout", "stderr", "content", "message"]
            .iter()
            .find_map(|k| map.get(*k))
            .map_or_else(|| value.to_string(), text_of),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Every tool call of the turn in order, from both trace shapes (flat harness events, Claude
/// stream-json).
fn trace_calls(rows: &[Value]) -> Vec<Call> {
    let mut calls = Vec::new();
    for row in rows {
        if let Value::Object(map) = row {
            let node = match map.get("data") {
                Some(data @ Value::Object(_)) => data,
                _ => row,
            };
            scan_trace(node, &mut calls);
        }
    }
    calls
}

fn scan_trace(node: &Value, calls: &mut Vec<Call>) {
    let Value::Object(map) = node else { return };
    let kind = first_of(map, &["type"]);
    match kind.as_str() {
        "tool_call" | "tool_use" | "tool_use_block" => {
            let name = first_of(map, &["toolName", "name"]);
            if !name.is_empty() {
                calls.push(Call {
                    name,
                    input: map
                        .get("input")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(), // silent-ok: Option, a call without an input object has empty input
                    id: first_of(map, &["toolCallId", "id", "tool_use_id"]),
                    result: String::new(),
                    raw: None,
                    is_error: map.get("is_error").is_some_and(truthy),
                });
            }
        }
        "tool_result" => {
            let id = first_of(map, &["toolCallId", "tool_use_id"]);
            // The newest call by that id; no match: the newest call still waiting.
            let by_id = (!id.is_empty())
                .then(|| calls.iter().rposition(|c| c.id == id))
                .flatten();
            let index = by_id.or_else(|| calls.iter().rposition(|c| c.raw.is_none()));
            if let Some(call) = index.map(|i| &mut calls[i]) {
                let raw = map
                    .get("output")
                    .or_else(|| map.get("content"))
                    .cloned()
                    .unwrap_or(Value::Null);
                call.result = text_of(&raw);
                call.raw = Some(raw);
                call.is_error = map.get("is_error").is_some_and(truthy);
            }
        }
        _ => {
            let content = match map.get("message") {
                Some(Value::Object(message)) => message.get("content"),
                _ => map.get("content"),
            };
            if let Some(Value::Array(blocks)) = content {
                blocks.iter().for_each(|b| scan_trace(b, calls));
            }
        }
    }
}

fn call_failed(call: &Call) -> bool {
    if call.is_error {
        return true;
    }
    let code = call
        .raw
        .as_ref()
        .and_then(|r| r.get("exitCode"))
        .and_then(Value::as_f64);
    code.is_some_and(|c| c != 0.0) || P7_FAILED_OUT.is_match(&call.result)
}

/// A passing test, typecheck, push or deploy: the trace, not the claim.
fn is_proof(call: &Call) -> bool {
    if call_failed(call) {
        return false;
    }
    let asked = Value::Object(call.input.clone()).to_string();
    if !P7_PROOF_CMD.is_match(&asked) {
        return false;
    }
    P7_QUIET_PROOF.is_match(&asked)
        || P7_PROOF_OUT.is_match(&call.result)
        // A test runner that printed nothing at all still exited 0.
        || (asked.to_lowercase().contains("test") && call.result.trim().is_empty())
}

fn edit_path(call: &Call) -> Option<String> {
    call.input_str("file_path")
        .or_else(|| call.input_str("path"))
        .or_else(|| {
            call.input
                .get("paths")
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .map(value_str)
        })
        .filter(|p| !p.is_empty())
}

fn edit_label(call: &Call) -> String {
    let base = edit_path(call)
        .map(|p| format!(" ({})", p.rsplit(['/', '\\']).next().unwrap_or(&p)))
        .unwrap_or_default(); // silent-ok: Option, no edit path means no label suffix
    format!("`{}`{base}", call.name)
}

/// True when the edit touched only .md/.txt paths (nothing runnable changed).
fn is_prose_edit(call: &Call) -> bool {
    let mut paths: Vec<String> = ["file_path", "path"]
        .iter()
        .filter_map(|k| call.input_str(k))
        .collect();
    if let Some(Value::Array(more)) = call.input.get("paths") {
        paths.extend(more.iter().filter(|v| truthy(v)).map(value_str));
    }
    !paths.is_empty()
        && paths.iter().all(|p| {
            let p = p.to_lowercase();
            p.ends_with(".md") || p.ends_with(".txt")
        })
}

/// Was the slash-command token invoked this turn?
fn skill_used(token: &str, invoked: &[String]) -> bool {
    let bare = token.trim_start_matches('/');
    let bare = bare.split(':').next().unwrap_or("").to_lowercase();
    if bare.is_empty() {
        return true;
    }
    invoked
        .iter()
        .any(|i| !i.is_empty() && (*i == bare || i.ends_with(&bare) || i.starts_with(&bare)))
}

/// `/api/context/inject`, `/c/1/repo` and `/tmp` are addresses, not skill names. `end` is a
/// byte offset.
fn is_path_token(text: &str, end: usize) -> bool {
    if text[end..].starts_with('/') {
        return true;
    }
    let start = text[..end].rfind('/').map_or(0, |i| i + 1);
    PATH_ROOTS.contains(&text[start..end].to_lowercase().as_str())
}

/// Byte offset `n` chars before `at` (clamped to 0).
fn chars_back(text: &str, at: usize, n: usize) -> usize {
    text[..at]
        .char_indices()
        .rev()
        .nth(n.saturating_sub(1))
        .map_or(0, |(i, _)| i)
}

/// Byte offset `n` chars after `at` (clamped to the end).
fn chars_forward(text: &str, at: usize, n: usize) -> usize {
    text[at..]
        .char_indices()
        .nth(n)
        .map_or(text.len(), |(i, _)| at + i)
}

fn last_chars(text: &str, n: usize) -> &str {
    &text[chars_back(text, text.len(), n)..]
}

/// P6: a skill claimed as run when the turn never called it, or a placeholder value
/// presented as a real result.
fn check_fake_skill(reply: &str, calls: &[Call]) -> Vec<Finding> {
    let text = claim_text(reply);
    if let Some(claim) = P6_SKILL_CLAIM.find(&text) {
        let window =
            &text[chars_back(&text, claim.start(), 40)..chars_forward(&text, claim.end(), 40)];
        let invoked: Vec<String> = calls
            .iter()
            .filter(|c| c.name.to_lowercase() == "skill")
            .map(|c| first_of(&c.input, &["skill", "name"]).to_lowercase())
            .collect();
        if let Some(token) = SLASH_TOKEN.find(claim.as_str())
            && !is_path_token(&text, claim.start() + token.end())
            && !P6_SKIP.is_match(window)
            && !skill_used(token.as_str(), &invoked)
        {
            return finding(
                "P6",
                t!(
                    th: "อ้างว่ารัน skill ที่เทิร์นนี้ไม่ได้เรียก",
                    en: "Claimed to run a skill that this turn did not call"
                ),
                t!(
                    th: format!("“{}” — ไม่มี skill call ในเทิร์นนี้", claim.as_str()),
                    en: format!("“{}” — no skill call in this turn", claim.as_str())
                ),
            );
        }
    }
    match P6_PLACEHOLDER.find(&text) {
        Some(ph) => finding(
            "P6",
            t!(
                th: "ข้อความปิดท้ายมีค่าตัวอย่างที่ไม่ได้มาจากงานจริง",
                en: "The closing message has sample values that did not come from the real work"
            ),
            t!(
                th: format!("เจอ “{}” ในข้อความตอบกลับ", ph.as_str()),
                en: format!("Found “{}” in the reply", ph.as_str())
            ),
        ),
        None => Vec::new(),
    }
}

/// Negation and plans precede the claim; after it, "ไม่มีอะไรค้าง" is a completion statement.
/// A question right after is no claim.
fn claim_negated(text: &str, start: usize, end: usize) -> bool {
    if P7_QUESTION.is_match(&text[end..chars_forward(text, end, 10)]) {
        return true;
    }
    let line = text[..start].rsplit('\n').next().unwrap_or("");
    let sentence = SENTENCE_END.split(line).last().unwrap_or("");
    if P7_NEGATED_EN.is_match(last_chars(sentence, 30)) {
        return true;
    }
    let words: Vec<&str> = line.split(' ').collect();
    // Claim glued to its run ("รอบสองแก้แล้ว"): that run; claim starts a word: the word before.
    let last = words.last().copied().unwrap_or("");
    let thai = if !last.is_empty() {
        last
    } else if words.len() > 1 {
        words[words.len() - 2]
    } else {
        ""
    };
    P7_NEGATED_TH.is_match(last_chars(thai, 12))
}

/// P7: "done" said in the reply with no passing proof after the last edit.
fn check_false_done(reply: &str, calls: &[Call]) -> Vec<Finding> {
    let text = claim_text(reply);
    // The first claim neither negated nor asked: "not done yet" must not hide a later "fixed".
    let Some(claim) = P7_CLAIM
        .find_iter(&text)
        .find(|c| !claim_negated(&text, c.start(), c.end()))
    else {
        return Vec::new();
    };
    let Some(last_edit) = calls.iter().rposition(Call::is_edit) else {
        return Vec::new(); // nothing changed: a summary, not a completion claim
    };
    if calls.iter().filter(|c| c.is_edit()).all(is_prose_edit) {
        return Vec::new(); // docs-only turn: the rules pack says it ends without tests
    }
    if calls[last_edit + 1..].iter().any(is_proof) {
        return Vec::new();
    }
    finding(
        "P7",
        t!(
            th: "บอกว่างานเสร็จโดยไม่มีหลักฐานหลังการแก้ครั้งสุดท้าย",
            en: "Said the work is done with no proof after the last edit"
        ),
        t!(
            th: format!(
                "“{}” — ไม่มี test/build/push ที่ผ่านหลัง {}",
                claim.as_str(),
                edit_label(&calls[last_edit])
            ),
            en: format!(
                "“{}” — no passing test/build/push after {}",
                claim.as_str(),
                edit_label(&calls[last_edit])
            )
        ),
    )
}

// --- repo baseline: what the turn added ---

/// Repo state right before the backend runs: the tracked baseline plus a line count of every
/// untracked source or `.md` file, so a page created this turn is read too (R8 does not miss
/// a new page). M6.7's sloppy guard needs the same
/// snapshot; share this one when it lands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Baseline {
    tracked: diff::Baseline,
    untracked: HashMap<String, HashMap<String, usize>>,
    /// The repo's owner-marked author emails ([`crate::owner_emails::load`]); one author in R4/R5.
    pub owner_emails: Vec<String>,
}

impl Baseline {
    /// Blocking: git plus file reads.
    pub fn capture(repo: &Path) -> Self {
        Self {
            tracked: diff::capture_baseline(repo),
            untracked: untracked_lines(repo)
                .into_iter()
                .map(|(path, lines)| (path, counts(lines)))
                .collect(),
            owner_emails: Vec::new(),
        }
    }

    /// `{file: added lines}` since the snapshot: tracked lines (vs the pre-run HEAD when the
    /// turn committed) minus lines already dirty, plus untracked lines minus those already
    /// there.
    fn added_since(&self, repo: &Path) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = diff::added_lines_since(repo, &self.tracked)
            .into_iter()
            .map(|(f, lines)| (f, lines.into_iter().map(|(_, c)| c).collect()))
            .collect();
        for (path, lines) in untracked_lines(repo) {
            let mut seen = self.untracked.get(&path).cloned().unwrap_or_default(); // silent-ok: Option, a new untracked file has no seen lines
            let fresh: Vec<String> = lines
                .into_iter()
                .filter(|l| match seen.get_mut(l) {
                    Some(n) if *n > 0 => {
                        *n -= 1;
                        false
                    }
                    _ => true,
                })
                .collect();
            if !fresh.is_empty() {
                out.entry(path).or_default().extend(fresh);
            }
        }
        out
    }
}

fn counts(lines: Vec<String>) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for l in lines {
        *map.entry(l).or_default() += 1;
    }
    map
}

fn is_md(path: &str) -> bool {
    path.to_lowercase().ends_with(".md")
}

/// Lines of each untracked source or `.md` file (first 200 files, none over 512000 bytes).
fn untracked_lines(repo: &Path) -> Vec<(String, Vec<String>)> {
    git(repo, &["ls-files", "--others", "--exclude-standard"])
        .lines()
        .map(str::trim)
        .filter(|p| !p.is_empty() && (is_source_path(p) || is_md(p)))
        .take(UNTRACKED_MAX_FILES)
        .filter_map(|p| {
            let full = repo.join(p);
            let meta = std::fs::metadata(&full).ok()?; // silent-ok: file listed by git vanished before the read, skipped
            if !meta.is_file() || meta.len() > UNTRACKED_MAX_BYTES {
                return None;
            }
            let bytes = std::fs::read(&full)
                .inspect_err(|e| tracing::warn!(path = %full.display(), error = %e, reason = "untracked file skipped", "rule check: untracked read failed"))
                .ok()?;
            let lines = String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::to_owned)
                .collect();
            Some((p.to_owned(), lines))
        })
        .collect()
}

const IGNORED_MARKS: [&str; 13] = [
    "/node_modules/",
    "/vendor/",
    "/dist/",
    "/build/",
    "/out/",
    "/target/",
    "/.venv/",
    "/venv/",
    "/__pycache__/",
    "/site-packages/",
    "/migrations/",
    "/.next/",
    "/coverage/",
];
const IGNORED_SUFFIXES: [&str; 7] = [
    ".min.js",
    ".min.css",
    ".bundle.js",
    ".js.map",
    ".css.map",
    "-lock.json",
    ".lock",
];
const SOURCE_SUFFIXES: [&str; 38] = [
    ".py", ".pyi", ".pyw", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte", ".go",
    ".rs", ".java", ".kt", ".kts", ".cs", ".rb", ".php", ".swift", ".c", ".h", ".cpp", ".hpp",
    ".cc", ".m", ".mm", ".sh", ".bash", ".zsh", ".ps1", ".psm1", ".sql", ".html", ".htm", ".css",
    ".scss", ".less",
];
const SOURCE_BASENAMES: [&str; 4] = ["makefile", "dockerfile", "rakefile", "justfile"];

/// Hand-written source, not vendored or generated. M6.7's sloppy guard owns the canonical
/// copy; switch to it when it lands.
fn is_source_path(path: &str) -> bool {
    let norm = format!("/{}", path.replace('\\', "/").trim_start_matches('/')).to_lowercase();
    let base = norm.rsplit('/').next().unwrap_or("");
    if IGNORED_MARKS.iter().any(|m| norm.contains(m))
        || IGNORED_SUFFIXES.iter().any(|s| base.ends_with(s))
    {
        return false;
    }
    SOURCE_SUFFIXES.iter().any(|s| base.ends_with(s))
        || SOURCE_BASENAMES
            .iter()
            .any(|b| base == *b || base.starts_with(&format!("{b}.")))
}

/// R7: a big code change with no `.md` touched, in a repo that has `docs/`.
fn check_docs(
    repo: &Path,
    added: &BTreeMap<String, Vec<String>>,
    baseline: &Baseline,
) -> Vec<Finding> {
    if !repo.join("docs").is_dir() {
        return Vec::new();
    }
    let code: Vec<usize> = added
        .iter()
        .filter(|(f, _)| is_source_path(f))
        .map(|(_, lines)| lines.len())
        .collect();
    let code_lines: usize = code.iter().sum();
    if code_lines < R7_MIN_ADDED_LINES {
        return Vec::new();
    }
    // A doc already dirty before the turn counts as touched: under-report, never over.
    let pre = baseline.tracked.head.as_deref().unwrap_or("HEAD");
    let changed = git(repo, &["diff", "--name-only", pre]);
    let untracked = git(repo, &["ls-files", "--others", "--exclude-standard"]);
    if changed
        .lines()
        .chain(untracked.lines())
        .any(|p| is_md(p.trim()))
    {
        return Vec::new();
    }
    finding(
        "R7",
        t!(
            th: "แก้โค้ดแต่ไม่แตะ doc",
            en: "Changed code but touched no doc"
        ),
        t!(
            th: format!("+{code_lines} บรรทัดใน {} ไฟล์ ไม่มี .md", code.len()),
            en: format!("+{code_lines} lines in {} files, no .md", code.len())
        ),
    )
}

/// All rule checks for one owner turn, sorted by rule. Empty = nothing to report.
pub fn check_turn(turn: &Turn) -> Vec<Finding> {
    let rows = trace_rows(turn.trace);
    let calls = trace_calls(&rows);
    let reply_prose = prose(turn.reply);
    let mut findings = check_language(&reply_prose);
    findings.extend(check_particles(&reply_prose));
    findings.extend(check_commands(
        &trace_commands(&rows),
        turn.owner_prompt,
        turn.allow_suite,
        turn.repo,
        turn.baseline.map_or(&[][..], |b| &b.owner_emails),
    ));
    findings.extend(check_fake_skill(turn.reply, &calls));
    findings.extend(check_false_done(turn.reply, &calls));
    if let (Some(repo), Some(baseline)) = (turn.repo, turn.baseline)
        && repo.is_dir()
    {
        if let Some(head) = &baseline.tracked.head {
            findings.extend(check_commits(
                repo,
                head,
                turn.owner_prompt,
                turn.trailer,
                &baseline.owner_emails,
            ));
        }
        let added = baseline.added_since(repo);
        findings.extend(check_docs(repo, &added, baseline));
        let md: BTreeMap<String, Vec<String>> =
            added.into_iter().filter(|(f, _)| is_md(f)).collect();
        findings.extend(check_doc_language(&md));
    }
    findings.sort_by_key(|f| f.rule);
    findings
}

/// Embed body: one ❌ line per broken rule.
pub fn format_report(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| format!("❌ **{}** {} — {}", f.rule, f.title, f.evidence))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The owner notice : the headline in the open, the report
/// folded behind "ดูรายละเอียด" as an orange embed (`held_notice`); none when the turn is clean.
pub fn notice(job_id: &str, findings: &[Finding]) -> Option<Notice> {
    if findings.is_empty() {
        return None;
    }
    let title = t!(
        th: format!("⚠️ backend ไม่ทำตามกฎ {} ข้อ (job {job_id})", findings.len()),
        en: format!("⚠️ The backend broke {} rule(s) (job {job_id})", findings.len())
    );
    Some(Notice::detail(
        &title,
        &format_report(findings),
        Some(ORANGE),
    ))
}
