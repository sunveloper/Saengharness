//! The judge turn's prompt and the parse of its reply (docs/prompt-eval.md).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::STATUS_OK;
use super::suite::{Artifact, Rubric, artifacts_clipped};

pub const JUDGE_RULES: &str = "You are an independent grader. Your ONLY job is to review the
work below and return one score.

Hard rules — these are enforced outside this conversation, and breaking them
voids your score:
- Do NOT create, edit, move or delete any file. You have no task in any
  directory. Everything you need is already in this message.
- Do NOT instruct, prompt, dispatch or in any way direct the agent that produced
  this work. You are not reviewing it for them; you are scoring it.
- Do NOT attempt to communicate with anyone. Do not ask questions. Do not
  request more information. Grade what is here.
- Do NOT run any tool. Read the text in this message and answer.
- Your entire reply must be the single JSON object described at the end.
";

pub const JUDGE_OUTPUT_CONTRACT: &str = r#"Reply with ONE JSON object and nothing else:

{"score": <integer 0-100>,
 "breakdown": {"<criterion>": <integer>, ...},
 "issues": ["<concrete defect, quoting the offending code>", ...],
 "verdict": "<two or three sentences>"}

Scoring guidance:
- You are grading ONE task out of 100. This is the whole scale for this task
  alone; it is not a share of some larger set, and no other task's work is
  yours to consider.
- Score against the ORIGINAL TASK below, requirement by requirement. A missing
  or wrong requirement costs points; polish that was never asked for earns none.
- The "breakdown" keys are yours to choose, one per requirement group, and they
  must sum to "score".
- Judge only what is in the artifacts. If the work is empty or missing, the
  score is 0 and "issues" says so.
"#;

/// With a rubric the criteria are fixed, so breakdowns line up across runs.
/// `{breakdown_shape}` is replaced with the `"key": <0-max>` list.
pub const JUDGE_RUBRIC_CONTRACT: &str = r#"Reply with ONE JSON object and nothing else:

{"score": <integer 0-100>,
 "breakdown": {{breakdown_shape}},
 "issues": ["<concrete defect, quoting the offending code>", ...],
 "verdict": "<two or three sentences>"}

Scoring guidance:
- You are grading ONE task out of 100. The maxima below are the whole scale for
  this task alone, not a share of some larger set.
- Use EXACTLY the criteria keys listed above — all of them, no extras, no
  renames. Each score is an integer from 0 to that criterion's maximum.
- "score" is the sum of the breakdown values. Add them up; do not estimate a
  total separately.
- Within a criterion, judge requirement by requirement. A missing or wrong
  requirement costs points; polish that was never asked for earns none.
- Judge only what is in the artifacts. If the work is empty or missing, every
  criterion is 0 and "issues" says so.
"#;

fn rubric_block(rubric: &Rubric) -> String {
    let mut out = String::from(
        "\n---\n\n# SCORING CRITERIA (fixed — use exactly these keys)\n\n\
         | key | max | what it covers |\n|---|---|---|\n",
    );
    for c in &rubric.criteria {
        let what = c
            .what
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('|', "\\|");
        out.push_str(&format!("| `{}` | {} | {what} |\n", c.key, c.max));
    }
    let total: i64 = rubric.criteria.iter().map(|c| c.max).sum();
    out.push_str(&format!("\nThe maxima sum to {total}.\n"));
    out
}

/// Rules, original task, artifacts, contract. Run statistics are deliberately left out (a
/// judge must score the result, not the effort), and the run folder is never named.
pub fn build_judge_prompt(
    prompt_name: &str,
    prompt_text: &str,
    artifacts: &[Artifact],
    target_status: &str,
    rubric: Option<&Rubric>,
) -> String {
    let mut p = String::from(JUDGE_RULES);
    p.push_str("\n---\n\n# ORIGINAL TASK GIVEN TO THE AGENT\n\n");
    p.push_str(&format!("(prompt file: `{prompt_name}`)\n\n"));
    p.push_str(prompt_text);
    if let Some(r) = rubric {
        p.push_str(&rubric_block(r));
    }
    p.push_str("\n\n---\n\n# WHAT THE AGENT PRODUCED\n\n");
    if target_status != STATUS_OK {
        p.push_str(&format!(
            "NOTE: the agent's run ended with status `{target_status}`, so the work \
             below may be incomplete. Score what exists.\n\n"
        ));
    }
    if artifacts_clipped(artifacts).is_some() {
        p.push_str(
            "NOTE: some artifacts below were shortened to fit this message, not by \
             the agent. Do not treat a `... (truncated)` marker or an omitted file \
             as incomplete work.\n\n",
        );
    }
    if artifacts.is_empty() {
        p.push_str("The agent produced NO files at all.\n\n");
    }
    for a in artifacts {
        p.push_str(&format!("## `{}` ({} bytes)\n\n", a.path, a.bytes));
        match &a.text {
            None => p.push_str(&format!(
                "({})\n\n",
                a.note.as_deref().unwrap_or("not shown")
            )),
            Some(text) => p.push_str(&format!("```\n{text}\n```\n\n")),
        }
    }
    p.push_str("---\n\n");
    match rubric {
        Some(r) => {
            let shape = r
                .criteria
                .iter()
                .map(|c| format!("\"{}\": <0-{}>", c.key, c.max))
                .collect::<Vec<_>>()
                .join(", ");
            p.push_str(&JUDGE_RUBRIC_CONTRACT.replace("{breakdown_shape}", &shape));
        }
        None => p.push_str(JUDGE_OUTPUT_CONTRACT),
    }
    p
}

static JSON_FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```(?:json)?\s*(\{.*?\})\s*```").expect("static regex"));

/// The first well-formed JSON object: a fenced block first, then a scan from each `{`.
fn first_json_object(text: &str) -> Option<Map<String, Value>> {
    if let Some(m) = JSON_FENCE.captures(text)
        && let Ok(Value::Object(o)) = serde_json::from_str(&m[1])
    {
        return Some(o);
    }
    text.match_indices('{').find_map(|(i, _)| {
        serde_json::Deserializer::from_str(&text[i..])
            .into_iter::<Value>()
            .next()
            // silent-ok: probing every '{' for a JSON object; a failed parse at a non-JSON brace is the normal case
            .and_then(Result::ok)
            .and_then(|v| match v {
                Value::Object(o) => Some(o),
                _ => None,
            })
    })
}

/// One parsed judge reply. `score: None` = the judge gave no usable score (never 0).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Judged {
    pub score: Option<i64>,
    pub breakdown: Value,
    pub issues: Vec<String>,
    pub verdict: String,
    pub raw: String,
    /// Disagreements with the rubric; reported, never repaired.
    pub rubric_problems: Option<Vec<String>>,
}

fn is_number(v: &Value) -> bool {
    v.is_number()
}

fn rubric_problems(
    breakdown: &Map<String, Value>,
    rubric: &Rubric,
    score: Option<i64>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let keys = rubric.keys();
    let mut missing: Vec<&String> = keys
        .iter()
        .filter(|k| !breakdown.contains_key(*k))
        .collect();
    let mut extra: Vec<&String> = breakdown.keys().filter(|k| !keys.contains(k)).collect();
    missing.sort();
    extra.sort();
    let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    if !missing.is_empty() {
        problems.push(format!("missing criteria: {}", join(&missing)));
    }
    if !extra.is_empty() {
        problems.push(format!("unexpected criteria: {}", join(&extra)));
    }
    let mut total = 0.0;
    let mut numeric = 0;
    for c in &rubric.criteria {
        let Some(v) = breakdown.get(&c.key) else {
            continue;
        };
        if !is_number(v) {
            problems.push(format!("{} is not a number", c.key));
            continue;
        }
        let n = v.as_f64().unwrap_or(0.0);
        numeric += 1;
        total += n;
        if !(0.0..=c.max as f64).contains(&n) {
            problems.push(format!("{}={v} outside 0-{}", c.key, c.max));
        }
    }
    if numeric > 0
        && let Some(s) = score
        && missing.is_empty()
        && extra.is_empty()
        && total.round() as i64 != s
    {
        let shown = if total.fract() == 0.0 {
            format!("{}", total as i64)
        } else {
            total.to_string()
        };
        problems.push(format!("breakdown sums to {shown}, score says {s}"));
    }
    problems
}

/// Score, breakdown, issues and verdict from a reply that may wrap its JSON in prose or a
/// fence; a score that is not an integer 0..=100 stays `None`.
pub fn parse_judge_reply(text: &str, rubric: Option<&Rubric>) -> Judged {
    let mut parsed = Judged {
        breakdown: Value::Object(Map::new()),
        raw: text.to_string(),
        ..Default::default()
    };
    let Some(data) = first_json_object(text) else {
        return parsed;
    };
    parsed.score = match data.get("score") {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .filter(|s| (0..=100).contains(s)),
        _ => None,
    };
    if let Some(Value::Object(b)) = data.get("breakdown") {
        parsed.breakdown = Value::Object(b.clone());
    }
    parsed.issues = match data.get("issues") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| match i {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    if let Some(Value::String(v)) = data.get("verdict") {
        parsed.verdict = v.clone();
    }
    if let (Some(r), Value::Object(b)) = (rubric, &parsed.breakdown) {
        let problems = rubric_problems(b, r, parsed.score);
        if !problems.is_empty() {
            parsed.rubric_problems = Some(problems);
        }
    }
    parsed
}
